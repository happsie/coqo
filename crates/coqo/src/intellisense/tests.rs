// SPDX-License-Identifier: Apache-2.0

//! The bolt's chrome against board 1, with the daemon's answer set as it
//! would arrive. The daemon's side (switching servers, the settings, the
//! agent policy) is tested in `coqod/tests/intellisense.rs`.

use std::rc::Rc;
use std::time::Duration;

use coqo_protocol::methods::intellisense::{
    LanguageInfo, LanguageState, ListResult, Needs, OnSource,
};
use coqo_protocol::methods::langservers::{InstallOffer, ManagedServer};
use coqo_protocol::methods::lsp::InstallInfo;
use coqo_protocol::methods::workspace::{RootId, WorkspaceId, WorkspaceInfo, WorkspaceRoot};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, AppContext as _, Bounds, ElementId, Entity, Point, WindowBounds,
        WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::{
    Bolt, button_label, bytes, detail, needs_user, on_for_file, row_tooltip, state_word, summary,
    total_memory,
};
use crate::shell::{DEFAULT_WORKSPACE, Shell};
use crate::workspace::{self, Workspaces};

const GB: u64 = 1024 * 1024 * 1024;
const MB: u64 = 1024 * 1024;

fn lang(id: &str, name: &str, ext: &str, server: &str) -> LanguageInfo {
    LanguageInfo {
        id: id.into(),
        name: name.into(),
        extensions: vec![ext.into()],
        server: server.into(),
        server_label: server.into(),
        on: false,
        source: OnSource::Default,
        woken_by_agent: false,
        state: LanguageState::Sleeping,
        rss_bytes: None,
        estimate_bytes: None,
        files: 3,
        progress: None,
        message: None,
        install: None,
        needs: None,
        stalled: false,
        log: None,
        ask: None,
        note: None,
        expired: false,
    }
}

/// Board 1: Kotlin on and indexed, Java asleep, and a third language whose
/// server is not installed.
fn board() -> ListResult {
    let kotlin = LanguageInfo {
        on: true,
        source: OnSource::Workspace,
        state: LanguageState::Ready,
        rss_bytes: Some(1400 * MB),
        ..lang("kotlin", "Kotlin", "kt", "kotlin-lsp")
    };
    let java = LanguageInfo {
        estimate_bytes: Some(1100 * MB),
        ..lang("java", "Java", "java", "jdtls")
    };
    let go = LanguageInfo {
        state: LanguageState::Missing,
        install: Some(InstallInfo {
            method: "goInstall".into(),
            package: "golang.org/x/tools/gopls".into(),
            version: "v0.20.0".into(),
            runtime: Some("go".into()),
        }),
        ..lang("go", "Go", "go", "gopls")
    };
    ListResult {
        languages: vec![kotlin, java, go],
        agents_wake: true,
        agent_idle_minutes: 10,
        indexing: false,
    }
}

#[test]
fn the_text_says_what_board_one_says() {
    let list = board();
    assert_eq!(
        button_label(Some(&list)).as_deref(),
        Some("Language intelligence: Kotlin on, Java and Go off")
    );
    assert_eq!(button_label(None), None);
    assert_eq!(state_word(&list.languages[0]), "ready");
    assert_eq!(state_word(&list.languages[1]), "sleeping");
    assert_eq!(state_word(&list.languages[2]), "missing");
    assert_eq!(detail(&list.languages[0]), "kotlin-lsp · indexed · 1.4 GB");
    assert_eq!(
        detail(&list.languages[1]),
        "jdtls · sleeping · ~1.1 GB when on"
    );
    assert_eq!(detail(&list.languages[2]), "gopls · Not installed");
    assert_eq!(
        summary(&list),
        (
            Some("⚡ Kotlin on".into()),
            Some("Java, Go · syntax only".into())
        )
    );
    assert_eq!(total_memory(&list), Some(1400 * MB));
    assert_eq!(bytes(150 * MB), "150 MB");
    assert_eq!(bytes(2 * GB), "2.0 GB");

    let mut woken = list.languages[1].clone();
    woken.woken_by_agent = true;
    woken.state = LanguageState::Indexing;
    woken.rss_bytes = Some(300 * MB);
    assert_eq!(
        detail(&woken),
        "jdtls · indexing… · 300 MB · woken by an agent"
    );
    // On the row it is a short word; the rest is in the tooltip.
    assert_eq!(state_word(&woken), "indexing");
    woken.progress = Some(coqo_protocol::methods::lsp::Progress {
        token: "t".into(),
        title: "Indexing".into(),
        message: None,
        percentage: Some(40),
    });
    assert_eq!(state_word(&woken), "indexing 40%");
    // Ready, but its server says the project did not load (#522).
    let mut failed = list.languages[0].clone();
    failed.message = Some("rust-analyzer: Failed to load workspaces.".into());
    assert_eq!(state_word(&failed), "problem");
    assert!(super::needs_attention(&failed));
    assert!(!super::needs_attention(&list.languages[0]));
    // Loading and silent for a while (#516).
    let mut stuck = list.languages[0].clone();
    stuck.state = LanguageState::Indexing;
    stuck.stalled = true;
    assert_eq!(state_word(&stuck), "not responding");
    assert!(super::needs_attention(&stuck));
    assert_eq!(
        row_tooltip(&woken, Some("Installs x"), Some("Needs Go"), None),
        "jdtls · indexing 40% · 300 MB · woken by an agent\nInstalls x\nNeeds Go"
    );
    // An expired copy skipped for Coqo's (#817): still just "ready", the
    // why in the tooltip.
    let mut fell_back = list.languages[0].clone();
    fell_back.note =
        Some("Your kotlin-lsp at /opt/bin/kotlin-lsp has expired; using Coqo's.".into());
    assert_eq!(state_word(&fell_back), "ready");
    assert!(!super::needs_attention(&fell_back));
    assert_eq!(
        row_tooltip(&fell_back, None, None, None),
        "kotlin-lsp · indexed · 1.4 GB\nYour kotlin-lsp at /opt/bin/kotlin-lsp has expired; using Coqo's."
    );
    // The user's own pick expired: one word on the row, what to do in the
    // tooltip.
    let mut expired = list.languages[0].clone();
    expired.state = LanguageState::Failed;
    expired.rss_bytes = None;
    expired.expired = true;
    expired.message = Some(
        "Your kotlin-lsp at /opt/bin/kotlin-lsp has expired: update it, or clear lsp.kotlin-lsp.command."
            .into(),
    );
    assert_eq!(state_word(&expired), "expired");
    assert!(super::needs_attention(&expired));
    assert_eq!(
        row_tooltip(&expired, None, None, None),
        "kotlin-lsp · expired\nYour kotlin-lsp at /opt/bin/kotlin-lsp has expired: update it, or clear lsp.kotlin-lsp.command."
    );
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    bolt: Entity<Bolt>,
    ws: WorkspaceId,
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

fn workspace_info() -> WorkspaceInfo {
    WorkspaceInfo {
        id: WorkspaceId("w1".into()),
        name: "checkout-service".into(),
        roots: vec![WorkspaceRoot {
            id: RootId(0),
            name: "checkout-service".into(),
            path: "/tmp/checkout-service".into(),
        }],
        created_at: 0,
        last_opened_at: 0,
        open: true,
        project: None,
        rail_position: None,
        home: false,
        color: None,
        icon: None,
    }
}

impl Ui {
    fn open(list: ListResult) -> Self {
        let cx = TestAppContext::single();
        let window = cx.update(|cx| {
            coqo_ui::init(Appearance::Dark, cx);
            workspace::init(None, cx);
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
            .unwrap()
            .0
        });
        let bolt = cx.read(|cx| Bolt::global(cx).unwrap());
        let ws = workspace_info().id;
        cx.update(|cx| {
            let workspaces = cx
                .update_window(window, |_, window, cx| Workspaces::for_window(window, cx))
                .unwrap()
                .unwrap();
            workspaces.update(cx, |w, cx| w.set_current_for_tests(workspace_info(), cx));
            bolt.update(cx, |b, cx| b.set_for_tests(ws.clone(), list, cx));
        });
        let mut ui = Self {
            cx,
            window,
            bolt,
            ws,
        };
        ui.frame();
        ui
    }

    fn frame(&mut self) {
        self.cx.run_until_parked();
        self.cx
            .update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn shows(&mut self, id: &str) -> bool {
        self.frame();
        self.cx
            .update_window(self.window, |_, window, _| {
                window.try_find(name(id)).is_some()
            })
            .unwrap()
    }

    /// The tooltip `id` shows on hover.
    fn tooltip(&mut self, id: &str) -> Option<String> {
        self.frame();
        self.cx
            .update_window(self.window, |_, window, cx| window.hover(name(id), cx))
            .unwrap();
        self.cx.executor().advance_clock(Duration::from_secs(1));
        self.frame();
        self.cx
            .update_window(self.window, |_, window, _| {
                window.try_find("tooltip")?.label().map(str::to_owned)
            })
            .unwrap()
    }

    fn click(&mut self, id: &str) {
        self.frame();
        self.cx
            .update_window(self.window, |_, window, cx| window.click(name(id), cx))
            .unwrap();
        self.frame();
    }
}

#[test]
fn the_popover_shows_one_switch_per_language_as_on_board_one() {
    let mut ui = Ui::open(board());
    // The button is lit ("Intellisense · 1 of 3"), the status bar sums up.
    assert!(ui.shows("bolt"));
    assert!(!ui.shows("bolt-label"), "the button is only the bolt");
    assert!(ui.shows("status-bolt-on"));
    // Off languages are only in the tooltip (#1164).
    assert!(!ui.shows("status-bolt-off"));
    assert!(!ui.shows("status-bolt-none"));
    assert!(!ui.shows("status-bolt-attention"));
    assert!(ui.shows("status-bolt-memory"));
    assert_eq!(
        ui.tooltip("status-bolt").as_deref(),
        Some("⚡ Kotlin on\nJava, Go · syntax only")
    );
    assert!(!ui.shows("bolt-popover"));

    ui.click("bolt");
    assert!(ui.shows("bolt-popover"));
    for id in ["kotlin", "java", "go"] {
        assert!(ui.shows(&format!("bolt-row-{id}")), "{id}'s row");
        assert!(ui.shows(&format!("bolt-state-{id}")), "{id}'s state word");
        assert!(
            !ui.shows(&format!("bolt-detail-{id}")),
            "{id}: no second line"
        );
    }
    assert!(ui.shows("bolt-switch-kotlin"));
    assert!(ui.shows("bolt-switch-java"));
    assert!(ui.shows("bolt-agents-wake"));
    assert!(!ui.shows("bolt-empty"));
    // A click outside closes it.
    ui.click("status-bar");
    assert!(!ui.shows("bolt-popover"));
}

#[test]
fn the_button_is_only_the_bolt_and_a_row_is_one_line() {
    let mut ui = Ui::open(board());
    ui.click("bolt");
    let (button, narrow) = ui
        .cx
        .update_window(ui.window, |_, window, _| {
            (
                window.find(name("bolt")).bounds(),
                window.find(name("bolt-popover")).bounds(),
            )
        })
        .unwrap();
    // A 15 px icon and padding: no label's width.
    assert!(button.size.width < px(50.), "{:?}", button.size);
    let mut heights = vec![];
    for id in ["kotlin", "java", "go"] {
        let (row, state) = ui
            .cx
            .update_window(ui.window, |_, window, _| {
                (
                    window.find(name(&format!("bolt-row-{id}"))).bounds(),
                    window.find(name(&format!("bolt-state-{id}"))).bounds(),
                )
            })
            .unwrap();
        assert!(row.size.height < px(46.), "{id}: {:?}", row.size);
        assert!(
            state.size.height < px(20.),
            "{id}: state word wraps: {:?}",
            state.size
        );
        assert!(row.right() <= narrow.right(), "{id} overflows the popover");
        heights.push(row.size.height);
    }
    assert!(heights.windows(2).all(|w| w[0] == w[1]), "{heights:?}");
}

#[test]
fn a_missing_server_shows_not_installed_and_install() {
    let mut ui = Ui::open(board());
    ui.click("bolt");
    assert!(ui.shows("bolt-install-go"), "Install instead of a switch");
    assert!(!ui.shows("bolt-switch-go"));
    // Without a daemon nothing is sent; the popover stays.
    ui.click("bolt-install-go");
    assert!(ui.shows("bolt-popover"));
}

fn managed_gopls(blocked: Option<&str>) -> ManagedServer {
    ManagedServer {
        id: "gopls".into(),
        name: "gopls".into(),
        languages: vec!["go".into()],
        in_use: None,
        installed: vec![],
        pinned: Some("v0.20.0".into()),
        update: None,
        previous: None,
        offer: Some(InstallOffer {
            method: "goInstall".into(),
            what: "golang.org/x/tools/gopls".into(),
            version: "v0.20.0".into(),
            from: "proxy.golang.org".into(),
            bytes: Some(40 * MB),
            approximate: true,
            runtime: Some("go".into()),
        }),
        blocked: blocked.map(str::to_owned),
        installing: None,
        error: None,
        needs: None,
        tried: vec![],
        note: None,
    }
}

#[test]
fn a_missing_server_says_what_install_fetches_before_it_does() {
    let mut ui = Ui::open(board());
    ui.cx.update(|cx| {
        ui.bolt.update(cx, |b, cx| {
            b.set_servers_for_tests(vec![managed_gopls(None)], cx)
        });
    });
    ui.click("bolt");
    assert!(ui.shows("bolt-install-go"));
    // What Install fetches is in the row's tooltip, not on the row.
    assert!(!ui.shows("bolt-confirm-go"));
    assert!(!ui.shows("bolt-blocked-go"));
}

/// What a server needs before it starts reads in the state word while it
/// installs; a server's one-click question is a button on its one-line
/// row (#687).
#[test]
fn a_runtime_install_and_a_question_show_on_the_row() {
    use coqo_protocol::methods::lsp::{Ask, Progress};
    let installing = LanguageInfo {
        on: true,
        state: LanguageState::Installing,
        message: Some("Installing JDK 25 for JDT LS…".into()),
        progress: Some(Progress {
            token: "coqo/provide".into(),
            title: "Installing JDK 25 for JDT LS".into(),
            message: Some("Downloading OpenJDK25U-jdk_x64_linux_hotspot_25.0.5.1_2.tar.gz".into()),
            percentage: Some(40),
        }),
        ..lang("java", "Java", "java", "jdtls")
    };
    assert_eq!(state_word(&installing), "installing JDK 25 40%");
    // The server's own install says only that.
    let server = LanguageInfo {
        message: None,
        ..installing.clone()
    };
    assert_eq!(state_word(&server), "installing 40%");

    let mut list = board();
    list.languages[1] = LanguageInfo {
        on: true,
        state: LanguageState::Ready,
        message: Some("JDT LS did not import the Gradle build: its Gradle wrapper …".into()),
        ask: Some(Ask {
            text: "JDT LS did not import the Gradle build: …".into(),
            label: "Trust this Gradle wrapper".into(),
            option: "gradle_wrappers".into(),
            value: "ab".repeat(32),
        }),
        ..lang("java", "Java", "java", "jdtls")
    };
    let mut ui = Ui::open(list);
    ui.click("bolt");
    assert!(ui.shows("bolt-ask-java"));
    assert!(!ui.shows("bolt-ask-kotlin"));
    let (row, ask, popover) = ui
        .cx
        .update_window(ui.window, |_, window, _| {
            (
                window.find(name("bolt-row-java")).bounds(),
                window.find(name("bolt-ask-java")).bounds(),
                window.find(name("bolt-popover")).bounds(),
            )
        })
        .unwrap();
    assert!(row.size.height < px(46.), "one line: {:?}", row.size);
    assert!(ask.right() <= popover.right(), "the button fits");
    // Without a daemon nothing is sent; the popover stays.
    ui.click("bolt-ask-java");
    assert!(ui.shows("bolt-popover"));
}

#[test]
fn a_missing_runtime_shows_instead_of_install() {
    let mut ui = Ui::open(board());
    let why = "Needs Go; it isn't on your PATH.";
    ui.cx.update(|cx| {
        ui.bolt.update(cx, |b, cx| {
            b.set_servers_for_tests(vec![managed_gopls(Some(why))], cx)
        });
    });
    ui.click("bolt");
    assert!(!ui.shows("bolt-blocked-go"), "the reason is in the tooltip");
    assert!(!ui.shows("bolt-install-go"));
    assert!(!ui.shows("bolt-confirm-go"));
}

/// Java and Kotlin with JetBrains' IntelliJ server missing: the user's own
/// install and license, so what it needs and its docs, never Install.
fn intellij_missing() -> ListResult {
    let needs = Needs {
        label: "Needs JetBrains' IntelliJ server (your license)".into(),
        url: "https://www.jetbrains.com/help/intellij-vscode/get_started_vs_code.html".into(),
    };
    let row = |id: &str, name: &str, ext: &str| LanguageInfo {
        state: LanguageState::Missing,
        needs: Some(needs.clone()),
        ..lang(id, name, ext, "intellij-server")
    };
    ListResult {
        languages: vec![row("java", "Java", "java"), row("kotlin", "Kotlin", "kt")],
        agents_wake: true,
        agent_idle_minutes: 10,
        indexing: false,
    }
}

#[test]
fn a_server_the_user_brings_says_what_it_needs_and_links_its_docs() {
    let list = intellij_missing();
    assert_eq!(state_word(&list.languages[0]), "missing");
    assert_eq!(
        detail(&list.languages[0]),
        "intellij-server · Needs JetBrains' IntelliJ server (your license)"
    );
    // The row says only "missing"; the tooltip has what it needs and where
    // Coqo looked (#515).
    let tip = row_tooltip(
        &list.languages[0],
        None,
        None,
        Some("Looked in: lsp.intellij-server.command; PATH"),
    );
    assert!(tip.contains("Needs JetBrains' IntelliJ server"), "{tip}");
    assert!(
        tip.contains("Looked in: lsp.intellij-server.command"),
        "{tip}"
    );
    let mut ui = Ui::open(list);
    ui.click("bolt");
    for id in ["java", "kotlin"] {
        assert!(ui.shows(&format!("bolt-docs-{id}")), "{id}: its docs");
        assert!(
            !ui.shows(&format!("bolt-install-{id}")),
            "{id}: never Install"
        );
        assert!(!ui.shows(&format!("bolt-switch-{id}")));
    }
}

#[test]
fn a_server_java_and_kotlin_share_counts_its_memory_once() {
    let mut list = intellij_missing();
    for l in &mut list.languages {
        l.on = true;
        l.state = LanguageState::Ready;
        l.needs = None;
        l.rss_bytes = Some(2 * GB);
    }
    assert_eq!(total_memory(&list), Some(2 * GB));
}

/// A language that is on and needs the user (failed, not installed) is in
/// the status bar beside what runs (#1164); off ones are not.
#[test]
fn the_status_bar_names_an_on_language_that_needs_the_user() {
    let mut list = board();
    list.languages[1].on = true;
    list.languages[1].state = LanguageState::Failed;
    list.languages[2].on = true;
    assert_eq!(
        needs_user(&list).as_deref(),
        Some("Java failed, Go not installed")
    );
    let mut ui = Ui::open(list);
    assert!(ui.shows("status-bolt-on"));
    assert!(ui.shows("status-bolt-attention"));
    assert!(!ui.shows("status-bolt-none"));
    assert_eq!(
        ui.tooltip("status-bolt").as_deref(),
        Some("⚡ Kotlin on\nJava failed, Go not installed\nJava, Go · syntax only")
    );
}

#[test]
fn nothing_on_reads_syntax_only_and_shows_no_memory() {
    let mut list = board();
    list.languages[0].on = false;
    list.languages[0].state = LanguageState::Sleeping;
    list.languages[0].rss_bytes = None;
    assert_eq!(
        button_label(Some(&list)).as_deref(),
        Some("Language intelligence: Kotlin, Java and Go off")
    );
    assert_eq!(summary(&list), (None, Some("Syntax only".into())));
    assert_eq!(needs_user(&list), None);
    let mut ui = Ui::open(list);
    // Nothing on: the bolt alone, the words in the tooltip (#1164).
    assert!(ui.shows("status-bolt-none"));
    assert!(!ui.shows("status-bolt-off"));
    assert!(!ui.shows("status-bolt-on"));
    assert!(!ui.shows("status-bolt-memory"));
    assert_eq!(ui.tooltip("status-bolt").as_deref(), Some("Syntax only"));
    let ws = ui.ws.clone();
    assert!(!ui.cx.read(|cx| on_for_file(cx, &ws, "Discount.kt")));
    let _ = &ui.bolt;
}

#[test]
fn file_tabs_of_a_language_that_is_on_get_the_bolt() {
    let ui = Ui::open(board());
    let ws = ui.ws.clone();
    ui.cx.read(|cx| {
        assert!(on_for_file(cx, &ws, "DiscountService.kt"));
        assert!(on_for_file(cx, &ws, "Money.KT"), "extensions in any case");
        assert!(
            !on_for_file(cx, &ws, "CheckoutService.java"),
            "Java is asleep"
        );
        assert!(!on_for_file(cx, &ws, "main.go"), "not installed");
        assert!(!on_for_file(cx, &ws, "README"));
        assert!(!on_for_file(cx, &WorkspaceId("other".into()), "A.kt"));
    });
}

/// Renders the shell with the bolt's popover open, offscreen, to PNGs for
/// review against board 1. Needs a GPU:
/// `cargo test -p coqo -- --ignored bolt_screenshots`. Writes to
/// `$COQO_SHOT_DIR` (default: the system temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn bolt_screenshots() {
    use coqo_ui::test::render_offscreen;

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let image = render_offscreen(appearance, size(1440., 900.), move |window, cx| {
            workspace::init(None, cx);
            crate::shell::init(cx);
            let bolt = Bolt::global(cx).unwrap();
            let handle = window.window_handle();
            let store = Rc::new(MemoryLayoutStore::default());
            cx.new(|cx| {
                let shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                shell
                    .workspaces()
                    .update(cx, |w, cx| w.set_current_for_tests(workspace_info(), cx));
                bolt.update(cx, |b, cx| {
                    b.set_for_tests(workspace_info().id, board(), cx);
                    b.open_for_tests(handle, cx);
                });
                shell
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-bolt-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

/// A server that exited during `initialize` says so in the row's tooltip, in
/// its own words (#818); the row keeps one short state word.
#[test]
fn a_failed_row_says_why_in_its_tooltip() {
    let row = LanguageInfo {
        state: LanguageState::Failed,
        message: Some(
            "exited during initialize (exit code 7): This build of kotlin-server has expired."
                .into(),
        ),
        ..lang("kotlin", "Kotlin", "kt", "kotlin-lsp")
    };
    assert_eq!(state_word(&row), "stopped");
    let tip = row_tooltip(&row, None, None, None);
    assert!(tip.contains("has expired."), "{tip}");
    let bare = crate::daemon::DaemonError::Protocol("error".into());
    assert_ne!(super::error_text(&bare), "error");
}

#[test]
fn a_workspace_is_followed_until_its_last_view_lets_go() {
    let mut cx = TestAppContext::single();
    let bolt = cx.new(|_| super::Bolt::default());
    let (ws, other) = (WorkspaceId("w".into()), WorkspaceId("x".into()));
    cx.update(|cx| {
        let (one, two) = (cx.new(|_| ()).entity_id(), cx.new(|_| ()).entity_id());
        bolt.update(cx, |b, cx| {
            b.watch(ws.clone(), one, cx);
            b.watch(ws.clone(), two, cx);
            b.watch(other.clone(), one, cx);
            b.unwatch(&ws, one, cx);
        });
        assert!(bolt.read(cx).is_watching(&ws), "one view still holds it");
        bolt.update(cx, |b, cx| b.unwatch(&ws, two, cx));
        assert!(!bolt.read(cx).is_watching(&ws), "the last let go");
        assert!(bolt.read(cx).is_watching(&other));
    });
}
