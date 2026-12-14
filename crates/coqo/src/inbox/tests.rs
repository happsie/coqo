// SPDX-License-Identifier: Apache-2.0

//! The PR inbox tab against a daemon served in-process: the real workspace
//! and git services (with the git mod, for `git/clone`), and a fake
//! `inbox/*` that serves a fixture snapshot and records what the UI asks.
//! Nothing here talks to a code host.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use coqo_client::{DaemonPaths, RuntimeDir};
use coqo_protocol::{
    Router, SeqLog, Server, ServerConfig,
    methods::{
        alerts::{Alert, AlertId, AlertKind, AlertTarget},
        inbox::{
            AccountState, ChangeRef, ChangeState, Changes, ChecksState, ChecksSummary, CloneUrls,
            Focus, Get, HostCapabilities, InboxAccount, InboxChanged, InboxRow, InboxSection,
            InboxSnapshot, LocalMatch, LocalProject, LocalWorktree, MarkRead, Refresh,
            RefreshParams, RepoRef, ReviewDecision, ReviewRequest, SectionKey,
        },
        workspace::{self as wsm, OpenParams, RootId, WorkspaceInfo},
    },
};
use coqo_storage::DataDirs;
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};
use tempfile::TempDir;
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

use super::{
    Filters, Inbox, LocalAction, Readiness, listed,
    view::{InboxTab, local_id, row_id, until},
    waiting_on_me,
};
use crate::{
    daemon::{self, DaemonConfig},
    settings::page::SettingsPage,
    shell::{DEFAULT_WORKSPACE, Shell},
    workspace::{self, Workspaces},
};

const TIMEOUT: Duration = Duration::from_secs(10);

// ---- fixtures -------------------------------------------------------------------------

fn repo(owner: &str, name: &str) -> RepoRef {
    RepoRef {
        provider: "github".into(),
        host: "github.com".into(),
        owner: owner.into(),
        name: name.into(),
    }
}

fn row(repo: &RepoRef, number: u64, title: &str, sections: &[SectionKey]) -> InboxRow {
    InboxRow {
        id: ChangeRef {
            repo: repo.clone(),
            number,
        },
        repo: repo.clone(),
        number,
        title: title.into(),
        url: format!("https://{}/{repo}/pull/{number}", repo.host),
        author: Some("jonas-b".into()),
        draft: false,
        state: ChangeState::Open,
        updated_at: crate::alerts::now_ms() - i64::try_from(number).unwrap() * 60_000,
        additions: 96,
        deletions: 3,
        checks: ChecksSummary {
            state: ChecksState::Passing,
            failing: 0,
            total: 6,
        },
        review_decision: None,
        review_requests: Vec::new(),
        sections: sections.to_vec(),
        re_review: false,
        unread: false,
        head_ref: None,
        clone_urls: CloneUrls {
            https: Some(format!("https://{}/{repo}.git", repo.host)),
            ssh: None,
        },
        local: None,
    }
}

fn caps() -> HostCapabilities {
    HostCapabilities {
        checks: true,
        drafts: true,
        ..HostCapabilities::default()
    }
}

fn account(host: &str, state: AccountState) -> InboxAccount {
    InboxAccount {
        provider: "github".into(),
        host: host.into(),
        user: Some("you".into()),
        state,
        refreshed_at: Some(0),
        capabilities: Some(caps()),
    }
}

/// `rows` sorted into their sections (each row in every section it names).
fn snapshot(accounts: Vec<InboxAccount>, rows: &[InboxRow]) -> InboxSnapshot {
    InboxSnapshot {
        accounts,
        sections: SectionKey::ALL
            .into_iter()
            .map(|key| {
                let rows: Vec<InboxRow> = rows
                    .iter()
                    .filter(|r| r.sections.contains(&key))
                    .cloned()
                    .collect();
                InboxSection {
                    key,
                    total: rows.len() as u64,
                    rows,
                }
            })
            .collect(),
    }
}

/// Board 5's inbox: three to review, one assigned, two of yours (one also
/// mentions you), one more mention.
fn board() -> Vec<InboxRow> {
    use SectionKey::*;
    let checkout = repo("acme", "checkout-service");
    let store = repo("acme", "web-storefront");
    let mut a = row(
        &checkout,
        482,
        "Add volume discount to checkout",
        &[ReviewRequested],
    );
    a.unread = true;
    let mut b = row(
        &store,
        1290,
        "Cart page: show discount line",
        &[ReviewRequested],
    );
    b.author = Some("sara-l".into());
    b.checks.state = ChecksState::Pending;
    b.additions = 41;
    b.deletions = 8;
    let mut c = row(
        &repo("acme", "payments-gateway"),
        77,
        "Retry policy for 3DS callbacks",
        &[ReviewRequested],
    );
    c.checks = ChecksSummary {
        state: ChecksState::Failing,
        failing: 2,
        total: 14,
    };
    c.review_requests = vec![ReviewRequest::Team {
        org: "acme".into(),
        slug: "payments".into(),
    }];
    let mut d = row(&checkout, 479, "Bump Spring Boot to 3.5", &[Authored]);
    d.review_decision = Some(ReviewDecision::Approved);
    d.author = Some("you".into());
    let mut e = row(&store, 1284, "Fix flaky cart test", &[Authored, Mentioned]);
    e.review_decision = Some(ReviewDecision::ChangesRequested);
    e.author = Some("you".into());
    e.draft = true;
    let f = row(
        &repo("acme", "platform"),
        301,
        "Deprecate PromoEngine",
        &[Mentioned],
    );
    let mut g = row(&checkout, 470, "Rate limit the coupon API", &[Assigned]);
    g.checks.state = ChecksState::None;
    vec![a, b, c, d, e, f, g]
}

// ---- a daemon with a fake inbox -----------------------------------------------------------

/// The fake `inbox/*`: a snapshot, and what the UI asked.
struct FakeInbox {
    snapshot: Mutex<InboxSnapshot>,
    log: Arc<SeqLog<InboxChanged>>,
    focus: Mutex<Vec<bool>>,
    read: Mutex<Vec<ChangeRef>>,
    refreshed: Mutex<Vec<RefreshParams>>,
}

impl FakeInbox {
    fn new(snapshot: InboxSnapshot) -> Arc<Self> {
        Arc::new(Self {
            snapshot: Mutex::new(snapshot),
            log: Arc::new(SeqLog::new(64)),
            focus: Mutex::default(),
            read: Mutex::default(),
            refreshed: Mutex::default(),
        })
    }

    fn snapshot(&self) -> InboxSnapshot {
        self.snapshot.lock().unwrap().clone()
    }

    /// A poll brought `snapshot`.
    fn publish(&self, snapshot: InboxSnapshot) {
        *self.snapshot.lock().unwrap() = snapshot.clone();
        self.log.publish(InboxChanged { snapshot });
    }

    fn focus(&self) -> Vec<bool> {
        self.focus.lock().unwrap().clone()
    }

    fn register(self: &Arc<Self>, router: Router) -> Router {
        let (get, focus, read, refresh, changes) = (
            Arc::clone(self),
            Arc::clone(self),
            Arc::clone(self),
            Arc::clone(self),
            Arc::clone(self),
        );
        router
            .method::<Get, _, _>(move |_, ()| {
                let snapshot = get.snapshot();
                async move { Ok(snapshot) }
            })
            .method::<Focus, _, _>(move |_, p| {
                focus.focus.lock().unwrap().push(p.focused);
                async { Ok(()) }
            })
            .method::<MarkRead, _, _>(move |_, p| {
                // As the daemon: the row is read, and the change goes out.
                let mut snapshot = read.snapshot();
                for row in snapshot.sections.iter_mut().flat_map(|s| s.rows.iter_mut()) {
                    if row.id == p.id {
                        row.unread = false;
                    }
                }
                read.read.lock().unwrap().push(p.id);
                read.publish(snapshot);
                async { Ok(()) }
            })
            .method::<Refresh, _, _>(move |_, p| {
                refresh.refreshed.lock().unwrap().push(p);
                let snapshot = refresh.snapshot();
                async move { Ok(snapshot) }
            })
            .topic::<Changes, _, _>(move |_, (), since| {
                let feed = changes.log.subscribe(since);
                async move { feed }
            })
    }
}

/// The workspace and git services (with the git mod) and the fake inbox,
/// on a socket.
struct InboxDaemon {
    runtime: Runtime,
    paths: DaemonPaths,
    fake: Arc<FakeInbox>,
    _stop: CancellationToken,
}

impl InboxDaemon {
    fn start(dir: &Path, snapshot: InboxSnapshot) -> Self {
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
        let workspaces = Arc::new(coqod::workspace::WorkspaceService::open(data).unwrap());
        let mods = coqo_kernel::Registries::new();
        coqo_git::register(&mods, coqo_git::GitOptions::default()).unwrap();
        let git = coqod::git::GitService::new(Arc::clone(&workspaces), mods);
        let fake = FakeInbox::new(snapshot);
        let router = coqod::git::register(Router::new(), git);
        let router = coqod::workspace::register(router, workspaces);
        let router = fake.register(router);
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        RuntimeDir::create(paths.runtime_dir()).unwrap();
        let listener = tokio::net::UnixListener::bind(paths.socket()).unwrap();
        runtime.spawn(coqo_protocol::unix::serve_unix(server, listener));
        drop(entered);
        Self {
            runtime,
            paths,
            fake,
            _stop: stop,
        }
    }

    /// Open `folder` as a workspace, from another client.
    fn open(&self, folder: &Path) -> WorkspaceInfo {
        let paths = self.paths.clone();
        let path = folder.to_str().unwrap().to_owned();
        self.runtime.block_on(async move {
            let (client, _) = coqo_client::connect(
                &paths,
                coqo_protocol::ClientConfig::new("coqo-tests", "test"),
            )
            .await
            .unwrap();
            client
                .request::<wsm::Open>(OpenParams {
                    path: Some(path),
                    ..OpenParams::default()
                })
                .await
                .unwrap()
        })
    }
}

struct Fixture {
    tmp: TempDir,
    project: PathBuf,
    daemon: InboxDaemon,
}

impl Fixture {
    fn new(snapshot: InboxSnapshot) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("demo-project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("README.md"), "# demo\n").unwrap();
        let project = project.canonicalize().unwrap();
        let daemon = InboxDaemon::start(tmp.path(), snapshot);
        Self {
            tmp,
            project,
            daemon,
        }
    }

    /// Another folder, `name`, with a README.
    fn folder(&self, name: &str) -> PathBuf {
        let path = self.tmp.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("README.md"), format!("# {name}\n")).unwrap();
        path.canonicalize().unwrap()
    }
}

// ---- the UI ---------------------------------------------------------------------------

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

fn open_ui(fixture: &Fixture) -> Ui {
    open_ui_with(fixture, MemoryLayoutStore::default())
}

/// [`open_ui`] over `store`: a clone shares its layouts, as the app's store
/// keeps them over a restart.
fn open_ui_with(fixture: &Fixture, store: MemoryLayoutStore) -> Ui {
    start_ui(fixture, store, Some(fixture.project.clone()))
}

/// A plain start (`coqo`, no folder): the window restores the daemon's
/// last workspace, so the fixture must have opened one.
fn restart_ui_with(fixture: &Fixture, store: MemoryLayoutStore) -> Ui {
    start_ui(fixture, store, None)
}

fn start_ui(fixture: &Fixture, store: MemoryLayoutStore, start: Option<PathBuf>) -> Ui {
    let mut cx = TestAppContext::single();
    cx.executor().allow_parking();
    let paths = fixture.daemon.paths.clone();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(paths);
        config.spawn = false;
        daemon::init(config, cx);
        workspace::init(start, cx);
        crate::shell::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1440.), px(900.)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            let store = Rc::new(store);
            cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx))
        })
        .expect("open shell window")
    });
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    let mut ui = Ui { cx, window, shell };
    ui.wait_for("the workspace", |ui| ui.workspace().is_some());
    ui.wait_for("the inbox", |ui| {
        ui.cx
            .read(|cx| Inbox::global(cx).unwrap().read(cx).snapshot().is_some())
    });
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
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn workspace(&mut self) -> Option<WorkspaceInfo> {
        let shell = self.shell.clone();
        self.cx
            .read(|cx| shell.read(cx).workspaces().read(cx).current().cloned())
    }

    fn shows(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn click(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
    }

    /// Show the inbox tab (as the rail button does), and return it.
    fn show_inbox(&mut self) -> Entity<InboxTab> {
        self.click(name("rail-inbox"));
        self.wait_for("the inbox tab", |ui| ui.tab().is_some());
        self.tab().unwrap()
    }

    /// The Pull requests place's dock, while the window shows it.
    fn place_dock(&mut self) -> Option<Entity<coqo_ui::dock::Dock>> {
        let shell = self.shell.clone();
        self.cx.read(|cx| shell.read(cx).place_dock().cloned())
    }

    /// The inbox tab, in the Pull requests place.
    fn tab(&mut self) -> Option<Entity<InboxTab>> {
        let dock = self.place_dock()?;
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .find_map(|t| dock.tab(t.id)?.downcast::<InboxTab>())
        })
    }

    /// The PR view, in the Pull requests place.
    fn pr_view(&mut self) -> Option<Entity<crate::pr_view::view::PrView>> {
        let dock = self.place_dock()?;
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .find_map(|t| dock.tab(t.id)?.downcast::<crate::pr_view::view::PrView>())
        })
    }

    /// Whether the window shows the Pull requests place.
    fn shows_pull_requests(&mut self) -> bool {
        let shell = self.shell.clone();
        self.cx.read(|cx| shell.read(cx).shows_pull_requests(cx))
    }

    fn rows(&mut self, tab: &Entity<InboxTab>) -> Vec<ChangeRef> {
        self.cx.read(|cx| tab.read(cx).listed_rows())
    }

    fn set_filters(&mut self, tab: &Entity<InboxTab>, filters: Filters) {
        let tab = tab.clone();
        self.frame(|window, cx| tab.update(cx, |t, cx| t.set_filters(filters, window, cx)));
    }
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

fn id_of(rows: &[InboxRow], number: u64) -> ChangeRef {
    rows.iter().find(|r| r.number == number).unwrap().id.clone()
}

// ---- tests ------------------------------------------------------------------------------

#[test]
fn the_sections_render_with_their_counts_and_the_rail_counts_the_reviews() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    // Three reviews requested: the rail's badge, before the tab is open.
    ui.wait_for("the badge", |ui| ui.shows(name("inbox-badge")));
    let tab = ui.show_inbox();
    let sections = ui.cx.read(|cx| tab.read(cx).listed_sections());
    // #1284 is yours and mentions you: listed once, under Yours.
    assert_eq!(
        sections,
        vec![
            (SectionKey::ReviewRequested, 3),
            (SectionKey::Assigned, 1),
            (SectionKey::Authored, 2),
            (SectionKey::Mentioned, 1),
        ]
    );
    // The first sections' headers are on screen; the list lays out the
    // rest as it scrolls.
    for key in [SectionKey::ReviewRequested, SectionKey::Assigned] {
        assert!(ui.shows(("inbox-section", key as usize)), "{key:?}");
    }
    assert_eq!(ui.rows(&tab).len(), 7);
    assert!(ui.shows(row_id(&id_of(&rows, 482))));
    // The unread one has its dot.
    assert!(ui.shows(name(&format!("inbox-unread-{}", id_of(&rows, 482)))));
    assert!(!ui.shows(name(&format!("inbox-unread-{}", id_of(&rows, 1290)))));
    assert!(ui.shows(name("inbox-account")));
}

#[test]
fn three_hundred_rows_render_virtualised() {
    let repos: Vec<RepoRef> = (0..12)
        .map(|i| repo("acme", &format!("service-{i}")))
        .collect();
    let rows: Vec<InboxRow> = (0..300u64)
        .map(|n| {
            let section = SectionKey::ALL[(n % 4) as usize];
            row(
                &repos[(n % 12) as usize],
                n + 1,
                &format!("Change {n}"),
                &[section],
            )
        })
        .collect();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    let tab = ui.show_inbox();
    let listed = ui.rows(&tab);
    assert_eq!(listed.len(), 300);
    let (first, last) = (listed[0].clone(), listed[299].clone());
    ui.wait_for("the first row", |ui| ui.shows(row_id(&first)));
    // Only what fits on screen is laid out.
    let drawn = listed.iter().filter(|id| ui.shows(row_id(id))).count();
    assert!(drawn > 3 && drawn < 40, "{drawn} rows drawn");
    assert!(!ui.shows(row_id(&last)));
    // However long the list, a row keeps the large row height: it never
    // shrinks to fit.
    ui.frame(|window, _| {
        let row = window.find(row_id(&first)).bounds();
        assert_eq!(row.size.height, px(32.), "{row:?}");
    });
    // Revealing the last one scrolls to it.
    ui.cx
        .update(|cx| tab.update(cx, |t, cx| t.reveal(&last, cx)));
    ui.wait_for("the last row", |ui| ui.shows(row_id(&last)));
    assert!(!ui.shows(row_id(&first)));
    assert_eq!(
        ui.cx.read(|cx| tab.read(cx).selected().cloned()),
        Some(last)
    );
}

#[test]
fn the_filters_narrow_the_list() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    let tab = ui.show_inbox();
    let numbers = |ui: &mut Ui| -> Vec<u64> {
        let mut n: Vec<u64> = ui.rows(&tab).iter().map(|r| r.number).collect();
        n.sort_unstable();
        n
    };
    // The chips.
    ui.click(name("inbox-filter-ci"));
    assert_eq!(numbers(&mut ui), vec![77]);
    ui.click(name("inbox-filter-ci"));
    ui.click(name("inbox-filter-drafts"));
    assert_eq!(numbers(&mut ui), vec![1284]);
    ui.click(name("inbox-filter-ready"));
    assert_eq!(numbers(&mut ui), vec![77, 301, 470, 479, 482, 1290]);
    ui.click(name("inbox-filter-ready"));
    // Waiting on me: the reviews asked of me, and mine with changes asked.
    ui.click(name("inbox-filter-waiting"));
    assert_eq!(numbers(&mut ui), vec![77, 482, 1284, 1290]);
    ui.click(name("inbox-filter-waiting"));
    // A repository, from its menu.
    ui.click(name("inbox-filter-repo"));
    ui.wait_for("the repository menu", |ui| {
        ui.shows(name("inbox-repo-menu"))
    });
    // Sorted: checkout-service, payments-gateway, platform, web-storefront.
    ui.click(("inbox-repo-option", 3usize));
    assert_eq!(numbers(&mut ui), vec![1284, 1290]);
    assert!(!ui.shows(name("inbox-repo-menu")));
    // Text: every word, anywhere, in any case.
    ui.set_filters(
        &tab,
        Filters {
            text: "CHECKOUT discount".into(),
            ..Filters::default()
        },
    );
    assert_eq!(numbers(&mut ui), vec![482]);
    ui.set_filters(
        &tab,
        Filters {
            text: "sara-l".into(),
            ..Filters::default()
        },
    );
    assert_eq!(numbers(&mut ui), vec![1290]);
    // Nothing matches: say so, and offer to clear.
    ui.set_filters(
        &tab,
        Filters {
            text: "nothing like this".into(),
            ..Filters::default()
        },
    );
    assert!(ui.shows(name("inbox-no-match")));
    ui.click(name("inbox-clear-filters"));
    assert_eq!(numbers(&mut ui).len(), 7);
}

#[test]
fn filters_and_waiting_on_me_by_the_rules() {
    let rows = board();
    let s = snapshot(Vec::new(), &rows);
    let all = listed(&s, &Filters::default());
    assert_eq!(all.iter().map(|l| l.rows.len()).sum::<usize>(), 7);
    let mine: Vec<u64> = rows
        .iter()
        .filter(|r| waiting_on_me(r))
        .map(|r| r.number)
        .collect();
    assert_eq!(mine, vec![482, 1290, 77, 1284]);
    // An authored one with failing checks waits on me too.
    let mut failing = rows[3].clone();
    failing.checks.state = ChecksState::Failing;
    assert!(waiting_on_me(&failing));
    let drafts = Filters {
        readiness: Readiness::Drafts,
        ..Filters::default()
    };
    assert!(drafts.is_active());
    assert!(!Filters::default().is_active());
    assert_eq!(
        listed(&s, &drafts)
            .iter()
            .flat_map(|l| l.rows.iter().map(|r| r.number))
            .collect::<Vec<_>>(),
        vec![1284]
    );
    assert_eq!(until(10 * 60_000 + 5, 0), "in 10 min");
    assert_eq!(until(0, 5), "in under a minute");
    assert_eq!(until(125 * 60_000, 0), "in 2 h 5 min");
}

#[test]
fn each_account_state_shows() {
    let rows = board();
    let mut ghe = row(
        &RepoRef {
            host: "ghe.acme.com".into(),
            ..repo("core", "ledger")
        },
        9,
        "Ledger export",
        &[SectionKey::ReviewRequested],
    );
    ghe.repo.host = "ghe.acme.com".into();
    ghe.id.repo.host = "ghe.acme.com".into();
    let mut all = rows.clone();
    all.push(ghe.clone());
    let reset = crate::alerts::now_ms() + 12 * 60_000 + 30_000;
    let accounts = vec![
        account("github.com", AccountState::Ok),
        InboxAccount {
            capabilities: None,
            user: None,
            ..account("gitlab.example.com", AccountState::SignedOut)
        },
        account(
            "ghe.acme.com",
            AccountState::RateLimited { reset_at: reset },
        ),
        account(
            "ghe.other.com",
            AccountState::Error {
                message: "the token lacks access to acme".into(),
            },
        ),
    ];
    let fixture = Fixture::new(snapshot(accounts, &all));
    let mut ui = open_ui(&fixture);
    let tab = ui.show_inbox();
    assert!(ui.shows(name("inbox-signed-out-1")));
    assert!(ui.shows(name("inbox-rate-limited-2")));
    assert!(ui.shows(name("inbox-error-3")));
    // Several accounts: a switcher, and each account's rows on their own.
    assert!(ui.shows(name("inbox-account-menu")));
    assert!(!ui.shows(name("inbox-account-all")));
    ui.click(name("inbox-account-menu"));
    assert!(ui.shows(name("inbox-account-all")));
    ui.click(("inbox-account", 2usize));
    assert!(!ui.shows(name("inbox-account-all")), "the menu closes");
    assert_eq!(ui.rows(&tab), vec![ghe.id.clone()]);
    // The other accounts' notes step aside.
    assert!(!ui.shows(name("inbox-error-3")));
    assert!(ui.shows(name("inbox-rate-limited-2")));
    ui.click(name("inbox-account-menu"));
    ui.click(name("inbox-account-all"));
    assert_eq!(ui.rows(&tab).len(), 8);

    // Try again refreshes that account.
    ui.click(name("inbox-retry-3"));
    ui.wait_for("the refresh", |_| {
        !fixture.daemon.fake.refreshed.lock().unwrap().is_empty()
    });
    let asked = fixture.daemon.fake.refreshed.lock().unwrap()[0].clone();
    assert_eq!(asked.host.as_deref(), Some("ghe.other.com"));
    assert_eq!(asked.provider.as_deref(), Some("github"));

    // Signing in leads to Settings → Code hosts.
    ui.click(name("inbox-sign-in-1"));
    ui.wait_for("the settings tab", |ui| {
        let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
        ui.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter_map(|t| dock.tab(t.id)?.downcast::<SettingsPage>())
                .any(|p| {
                    p.read(cx).selected(cx).as_deref() == Some(crate::settings::code_hosts::PAGE)
                })
        })
    });
}

#[test]
fn no_account_yet_offers_to_sign_in() {
    let fixture = Fixture::new(InboxSnapshot::default());
    let mut ui = open_ui(&fixture);
    ui.show_inbox();
    assert!(ui.shows(name("inbox-no-accounts")));
    assert!(ui.shows(name("inbox-no-accounts-sign-in")));
}

#[test]
fn the_local_action_follows_where_the_code_is() {
    let rows = board();
    let fixture = Fixture::new(InboxSnapshot::default());
    let other = fixture.folder("checkout-service");
    let wt_folder = fixture.folder("checkout-service-worktrees-482");
    let project = fixture.daemon.open(&other);
    let root = project.roots[0].id;
    let mut worktree = rows[0].clone();
    worktree.local = Some(LocalMatch {
        projects: vec![LocalProject {
            workspace: project.id.clone(),
            root,
        }],
        worktree: Some(LocalWorktree {
            workspace: None,
            path: wt_folder.to_str().unwrap().to_owned(),
            branch: "feature/volume-discount".into(),
            state: None,
        }),
    });
    let mut cloned = rows[3].clone();
    cloned.local = Some(LocalMatch {
        projects: vec![LocalProject {
            workspace: project.id.clone(),
            root: RootId(0),
        }],
        worktree: None,
    });
    let elsewhere = rows[1].clone();
    // The labels by shape.
    assert_eq!(
        LocalAction::of(&worktree),
        LocalAction::OpenWorktree {
            workspace: None,
            path: wt_folder.to_str().unwrap().to_owned()
        }
    );
    assert_eq!(LocalAction::of(&worktree).label(&worktree), "Open worktree");
    assert_eq!(LocalAction::of(&cloned).label(&cloned), "Open project");
    assert_eq!(
        LocalAction::of(&elsewhere).label(&elsewhere),
        "Clone acme/web-storefront…"
    );
    fixture.daemon.fake.publish(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &[worktree.clone(), cloned.clone(), elsewhere.clone()],
    ));
    let mut ui = open_ui(&fixture);
    ui.show_inbox();

    // Open project: the window switches to it.
    ui.wait_for("the row", |ui| ui.shows(local_id(&cloned.id)));
    ui.click(local_id(&cloned.id));
    ui.wait_for("the project", |ui| {
        ui.workspace().is_some_and(|w| w.id == project.id)
    });
    // The window shows the project, its strip without Pull requests
    // (#1231); the place's tabs are kept for the rail's button.
    assert!(!ui.shows_pull_requests());
    assert!(!ui.shows(name("pull-requests-header")));
    ui.click(name("rail-inbox"));
    ui.wait_for("the place again", |ui| ui.tab().is_some());

    // A worktree made outside Coqo: its folder opens as a workspace.
    ui.show_inbox();
    ui.wait_for("the row", |ui| ui.shows(local_id(&worktree.id)));
    ui.click(local_id(&worktree.id));
    ui.wait_for("the worktree", |ui| {
        ui.workspace()
            .is_some_and(|w| Path::new(&w.roots[0].path) == wt_folder)
    });

    // Not cloned: the folder picker asks where.
    ui.show_inbox();
    ui.wait_for("the row", |ui| ui.shows(local_id(&elsewhere.id)));
    ui.click(local_id(&elsewhere.id));
    ui.wait_for("the folder picker", |ui| ui.cx.did_prompt_for_paths());
    ui.cx.simulate_path_prompt_response(|_| None);
}

#[test]
fn clone_runs_through_the_route_then_opens_the_project() {
    use coqo_git::testing::{Fixture as Repo, bare};

    let fixture = Fixture::new(InboxSnapshot::default());
    // A bare repository stands in for the host: no network.
    let remote = bare(&fixture.tmp.path().join("remote").join("web-storefront.git"));
    let them = Repo::init(&fixture.tmp.path().join("them"));
    them.write("README.md", "# storefront\n");
    them.commit_all("initial");
    them.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    them.git(&["push", "-q", "-u", "origin", "main"]);
    let mut target = board()[1].clone();
    target.clone_urls = CloneUrls {
        https: Some(remote.to_str().unwrap().to_owned()),
        ssh: None,
    };
    fixture.daemon.fake.publish(snapshot(
        vec![account("github.com", AccountState::Ok)],
        std::slice::from_ref(&target),
    ));
    let parent = fixture.folder("code");
    let mut ui = open_ui(&fixture);
    ui.show_inbox();
    ui.wait_for("the row", |ui| ui.shows(local_id(&target.id)));
    ui.click(local_id(&target.id));
    ui.wait_for("the folder picker", |ui| ui.cx.did_prompt_for_paths());
    let pick = parent.clone();
    ui.cx
        .simulate_path_prompt_response(move |_| Some(vec![pick]));
    let dest = parent.join("web-storefront");
    ui.wait_for("the cloned project", |ui| {
        ui.workspace()
            .is_some_and(|w| Path::new(&w.roots[0].path) == dest)
    });
    assert_eq!(
        std::fs::read_to_string(dest.join("README.md")).unwrap(),
        "# storefront\n"
    );
    // https was the only URL: it was the one used.
    let url = std::process::Command::new("git")
        .args(["remote", "get-url", "origin"])
        .current_dir(&dest)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&url.stdout).trim(),
        remote.to_str().unwrap()
    );
}

#[test]
fn a_failed_clone_says_why_on_the_row() {
    let mut target = board()[1].clone();
    target.clone_urls = CloneUrls::default();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        std::slice::from_ref(&target),
    ));
    let parent = fixture.folder("code");
    let mut ui = open_ui(&fixture);
    let tab = ui.show_inbox();
    let row = target.clone();
    ui.cx
        .update(|cx| tab.update(cx, |t, cx| t.clone_into(&row, parent, cx)));
    let error = name(&format!("inbox-clone-error-{}", target.id));
    ui.wait_for("the clone's failure", |ui| ui.shows(error.clone()));
}

#[test]
fn opening_a_row_opens_its_page_and_marks_it_read() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    let tab = ui.show_inbox();
    let id = id_of(&rows, 482);
    let dot = name(&format!("inbox-unread-{id}"));
    ui.wait_for("the unread dot", |ui| ui.shows(dot.clone()));
    ui.click(row_id(&id));
    ui.wait_for("inbox/markRead", |_| {
        fixture.daemon.fake.read.lock().unwrap().contains(&id)
    });
    // The PR view (#106) opens as a tab beside the inbox's, in front; no
    // browser.
    ui.wait_for("the PR view", |ui| ui.pr_view().is_some());
    let view = ui.pr_view().unwrap();
    assert_eq!(ui.cx.read(|cx| view.read(cx).id().clone()), id);
    assert_eq!(ui.cx.opened_url(), None);
    let dock = ui.place_dock().unwrap();
    let (groups, front) = ui.cx.read(|cx| {
        let d = dock.read(cx);
        let front = d.active_tab().and_then(|t| d.tab(t)).map(|t| t.kind(cx));
        (d.tree().groups().len(), front)
    });
    assert_eq!(groups, 1, "the PR view opens in the inbox's tab group");
    assert_eq!(front.as_deref(), Some(crate::pr_view::KIND));
    ui.wait_for("the dot to go", |ui| !ui.shows(dot.clone()));
    assert_eq!(ui.cx.read(|cx| tab.read(cx).selected().cloned()), Some(id));
}

#[test]
fn the_daemon_hears_inbox_focus_on_show_and_hide() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    // Not on screen yet: nothing said.
    assert!(fixture.daemon.fake.focus().is_empty());
    ui.show_inbox();
    ui.wait_for("focus", |_| fixture.daemon.fake.focus() == vec![true]);
    // Another tab in front of it: hidden.
    let shell = ui.shell.clone();
    ui.frame(|window, cx| shell.update(cx, |s, cx| s.show_agents(window, cx)));
    ui.wait_for("unfocus", |_| {
        fixture.daemon.fake.focus() == vec![true, false]
    });
    // Back.
    ui.click(name("rail-inbox"));
    ui.wait_for("focus again", |_| {
        fixture.daemon.fake.focus() == vec![true, false, true]
    });
    assert!(
        ui.cx
            .read(|cx| Inbox::global(cx).unwrap().read(cx).is_focused())
    );
}

#[test]
fn an_inbox_alert_reveals_its_row_and_opens_its_pr_view() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    let id = id_of(&rows, 301);
    let alert = Alert {
        id: AlertId(1),
        kind: AlertKind::NeedsYou,
        title: "Review requested: Deprecate PromoEngine".into(),
        body: None,
        workspace: None,
        session: None,
        target: Some(AlertTarget::ChangeRequest { id: id.clone() }),
        source: "inbox.review_requested".into(),
        key: id.to_string(),
        created_at: 0,
        updated_at: 0,
        resolved_at: None,
        seq: 1,
        read: false,
        dismissed: false,
    };
    // A filter that hides it: the alert clears it.
    let tab = ui.show_inbox();
    ui.set_filters(
        &tab,
        Filters {
            ci_failing: true,
            ..Filters::default()
        },
    );
    let shell = ui.shell.clone();
    ui.frame(|window, cx| shell.update(cx, |s, cx| s.open_alert(alert, window, cx)));
    // The PR view is in front, in a tab beside the inbox's; the inbox
    // behind it has the row selected, its filter cleared.
    ui.wait_for("the PR view", |ui| ui.pr_view().is_some());
    let view = ui.pr_view().unwrap();
    assert_eq!(ui.cx.read(|cx| view.read(cx).id().clone()), id);
    ui.wait_for("the row selected", |ui| {
        ui.cx.read(|cx| tab.read(cx).selected().cloned()) == Some(id.clone())
    });
    assert!(!ui.cx.read(|cx| tab.read(cx).filters().is_active()));
    // Back on the inbox, the row is there.
    ui.click(name("rail-inbox"));
    ui.wait_for("the row", |ui| ui.shows(row_id(&id)));
}

#[test]
fn inbox_text_has_no_key_hints() {
    let source = [include_str!("mod.rs"), include_str!("view.rs")].concat();
    for hint in ["Enter", "Esc", "Ctrl", "Cmd", "press", "⌘"] {
        let found = source
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .filter(|l| l.contains('"'))
            .any(|l| l.contains(hint));
        assert!(!found, "a key hint in the inbox: {hint}");
    }
}

/// Renders the inbox offscreen to PNGs, for visual review against board 5.
/// Needs a GPU: `cargo test -p coqo -- --ignored inbox_screenshots`. Writes
/// to `$COQO_SHOT_DIR` (default: the system temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn inbox_screenshots() {
    use coqo_ui::test::render_offscreen;

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut rows = board();
    rows[1].local = Some(LocalMatch {
        projects: vec![LocalProject {
            workspace: coqo_protocol::methods::workspace::WorkspaceId("ws-1".into()),
            root: RootId(0),
        }],
        worktree: None,
    });
    rows[0].local = Some(LocalMatch {
        projects: Vec::new(),
        worktree: Some(LocalWorktree {
            workspace: None,
            path: "/home/you/code/checkout-service-worktrees/volume-discount".into(),
            branch: "feature/volume-discount".into(),
            state: None,
        }),
    });
    let reset = crate::alerts::now_ms() + 12 * 60_000 + 30_000;
    let accounts = vec![
        account("github.com", AccountState::Ok),
        account(
            "ghe.acme.com",
            AccountState::RateLimited { reset_at: reset },
        ),
    ];
    let snapshot = snapshot(accounts, &rows);
    let selected = rows[0].id.clone();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let (snapshot, selected) = (snapshot.clone(), selected.clone());
        let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
            workspace::init(None, cx);
            crate::shell::init(cx);
            let inbox = Inbox::global(cx).unwrap();
            inbox.update(cx, |i, cx| i.set_for_tests(snapshot.clone(), cx));
            let store = Rc::new(MemoryLayoutStore::default());
            cx.new(|cx| {
                let mut shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                shell.show_inbox(window, cx);
                let dock = shell.place_dock().unwrap().clone();
                let tab = {
                    let dock = dock.read(cx);
                    dock.tree()
                        .tabs()
                        .into_iter()
                        .find_map(|t| dock.tab(t.id)?.downcast::<InboxTab>())
                };
                if let Some(tab) = tab {
                    tab.update(cx, |t, cx| t.reveal(&selected, cx));
                }
                shell
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-inbox-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
    let _ = Workspaces::global;
}

#[test]
fn a_row_with_long_text_wraps_around_its_local_action_in_a_narrow_window() {
    let long = repo(
        "an-organisation-with-a-long-name",
        "a-repository-with-an-even-longer-name",
    );
    let mut long_row = row(
        &long,
        4242,
        "Rework the checkout flow so that long titles, branch names and repository names never smash into the action",
        &[SectionKey::ReviewRequested],
    );
    long_row.author = Some("an-author-with-a-very-long-login-name".into());
    long_row.review_requests = (0..4)
        .map(|i| ReviewRequest::Team {
            slug: format!("platform-engineering-and-reliability-{i}"),
            org: "acme".into(),
        })
        .collect();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        std::slice::from_ref(&long_row),
    ));
    let mut ui = open_ui(&fixture);
    ui.show_inbox();
    for (w, h) in [(900., 600.), (700., 500.)] {
        ui.frame(|window, _| window.resize(size(px(w), px(h))));
        let id = long_row.id.clone();
        ui.wait_for("the row", |ui| ui.shows(local_id(&id)));
        ui.frame(|window, _| {
            let card = window.find(("inbox-card", 0usize)).bounds();
            let action = window.find(local_id(&id)).bounds();
            let facts = window
                .find(ElementId::Name(format!("inbox-facts-{id}").into()))
                .bounds();
            let title = window
                .find(ElementId::Name(format!("inbox-title-{id}").into()))
                .bounds();
            let repo = window
                .find(ElementId::Name(format!("inbox-repo-{id}").into()))
                .bounds();
            for (what, b) in [
                ("action", action),
                ("facts", facts),
                ("title", title),
                ("repo", repo),
            ] {
                assert!(
                    b.left() >= card.left() && b.right() <= card.right(),
                    "{w}x{h}: {what} {b:?} leaves the card {card:?}"
                );
            }
            // The action never sits on the facts: beside them, or below.
            let across = action.left() < facts.right() && facts.left() < action.right();
            let down = action.top() < facts.bottom() && facts.top() < action.bottom();
            assert!(!(across && down), "{w}x{h}: {action:?} overlaps {facts:?}");
        });
    }
}

#[test]
fn a_row_opens_on_the_host_from_its_context_menu_and_the_list_fills_the_tab() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    let tab = ui.show_inbox();
    ui.wait_for("the rows", |ui| !ui.rows(&tab).is_empty());
    // One row, so its card is the only one.
    ui.set_filters(
        &tab,
        Filters {
            text: "payments".into(),
            ..Filters::default()
        },
    );
    ui.wait_for("one row", |ui| ui.rows(&tab).len() == 1);
    // The list fills the tab, not a column of its own width.
    ui.frame(|window, _| {
        let tab = window.find("inbox").bounds();
        let card = window.find(("inbox-card", 0usize)).bounds();
        assert!(
            card.size.width > tab.size.width * 0.8,
            "the card {card:?} fills the tab {tab:?}"
        );
    });
    // Right-click offers "Open on GitHub", which opens the row's page.
    assert!(!ui.shows("inbox-row-menu"));
    ui.frame(|window, cx| window.right_click(("inbox-card", 0usize), cx));
    ui.wait_for("the menu", |ui| ui.shows("inbox-row-menu"));
    let first = ui.rows(&tab).remove(0);
    let url = rows
        .iter()
        .find(|r| r.id == first)
        .map(|r| r.url.clone())
        .unwrap();
    ui.click(name(&format!("inbox-open-on-host-{first}")));
    assert_eq!(ui.cx.opened_url().as_deref(), Some(url.as_str()));
    ui.wait_for("the menu to close", |ui| !ui.shows("inbox-row-menu"));
}

/// Review 2026-12-04: a clone that finished with no window left to open it
/// says so, instead of staying "Cloning" for ever.
#[test]
fn a_clone_with_no_window_left_to_open_it_says_so() {
    use coqo_git::testing::{Fixture as Repo, bare};

    let fixture = Fixture::new(InboxSnapshot::default());
    let remote = bare(&fixture.tmp.path().join("remote").join("web-storefront.git"));
    let them = Repo::init(&fixture.tmp.path().join("them"));
    them.write("README.md", "# storefront\n");
    them.commit_all("initial");
    them.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    them.git(&["push", "-q", "-u", "origin", "main"]);
    let mut target = board()[1].clone();
    target.clone_urls = CloneUrls {
        https: Some(remote.to_str().unwrap().to_owned()),
        ssh: None,
    };
    let parent = fixture.folder("code");
    let mut ui = open_ui(&fixture);
    ui.show_inbox();
    let row = target.clone();
    ui.cx.update(|cx| {
        let inbox = Inbox::global(cx).unwrap();
        inbox.update(cx, |i, cx| {
            i.clone_into(&row, parent, coqo_ui::gpui::WeakEntity::new_invalid(), cx)
        });
    });
    ui.wait_for("the clone's outcome", |ui| {
        ui.cx.read(|cx| {
            matches!(
                Inbox::global(cx).unwrap().read(cx).cloning(&target.id),
                Some(crate::inbox::Cloning::Failed(_))
            )
        })
    });
}

/// Declutter: the header is one row and a pull request is one line, at the
/// small-window size too.
#[test]
fn the_header_is_one_row_and_a_pull_request_one_line() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    let tab = ui.show_inbox();
    ui.wait_for("the rows", |ui| !ui.rows(&tab).is_empty());
    ui.set_filters(
        &tab,
        Filters {
            text: "payments".into(),
            ..Filters::default()
        },
    );
    ui.wait_for("one row", |ui| ui.rows(&tab).len() == 1);
    for (w, h) in [(1440., 900.), (900., 600.)] {
        ui.frame(|window, _| window.resize(size(px(w), px(h))));
        ui.wait_for("the header", |ui| ui.shows("inbox-header"));
        ui.frame(|window, _| {
            let tab = window.find("inbox").bounds();
            let header = window.find("inbox-header").bounds();
            let card = window.find(("inbox-card", 0usize)).bounds();
            assert!(header.size.height < px(48.), "{w}x{h}: one row {header:?}");
            assert!(card.size.height < px(36.), "{w}x{h}: one line {card:?}");
            for id in ["inbox-filter", "inbox-filter-repo", "inbox-refresh"] {
                let b = window.find(id).bounds();
                assert!(
                    b.left() >= tab.left() && b.right() <= tab.right(),
                    "{w}x{h}: {id} {b:?} leaves the tab {tab:?}"
                );
            }
        });
    }
}

mod place;
