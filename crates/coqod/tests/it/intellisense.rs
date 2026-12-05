// SPDX-License-Identifier: Apache-2.0

//! The ⚡ bolt as the daemon wires it (issue #48): `intellisense/*` over the
//! language servers of #47, with the scripted server
//! (`coqod-fake-lsp-server`) standing in for kotlin-lsp and JDT LS, and the
//! real settings service and workspace state. No network.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use coqo_kernel::Registries;
use coqo_lsp_client::registry::{DocumentFilter, InstallRecipe, RootMode};
use coqo_lsp_client::{BoxFuture, ManagerConfig, Registry, ServerDef};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::intellisense::{
    self as ism, LanguageInfo, LanguageState, ListParams, OnSource, SetParams,
};
use coqo_protocol::methods::lsp::Progress;
use coqo_protocol::methods::workspace::{OpenParams, WorkspaceId};
use coqo_protocol::server::{Server, ServerConfig};
use coqo_protocol::{Client, ClientConfig, ErrorObject, Router};
use coqo_storage::DataDirs;
use coqod::buffers::{BufferConfig, BufferService};
use coqod::intellisense::{
    self, AgentAccess, InstallProgress, IntellisenseConfig, IntellisenseService, NoInstaller,
    RefusalReason, ServerInstaller,
};
use coqod::lsp::LspService;
use coqod::settings::SettingsService;
use coqod::workspace::WorkspaceService;
use tokio_util::sync::CancellationToken;

const FAKE: &str = env!("CARGO_BIN_EXE_coqod-fake-lsp-server");
const TIMEOUT: Duration = Duration::from_secs(10);

/// The test servers, under the built-in languages' ids so the settings
/// schema has their `intellisense.<language>` keys: kotlin-lsp and JDT LS
/// are the scripted server; Go's is a command found only once "installed".
fn registry() -> Registry {
    let mut r = Registry::empty();
    r.add(
        ServerDef::new(
            "kotlin-lsp",
            "Kotlin (fake)",
            "coqod-fake-lsp-server",
            vec![DocumentFilter::new("kotlin", &["*.kt", "*.kts"])],
        )
        .args(&["--name", "kotlin-lsp"])
        .roots(RootMode::Outermost, &["pom.xml"]),
    );
    // Companions of Kotlin (as ESLint is one of TypeScript's): no switch of
    // their own. One is installed, one is not.
    r.add(
        ServerDef::new(
            "kotlin-lint",
            "Kotlin linter (fake)",
            "coqod-fake-lsp-server",
            vec![DocumentFilter::new("kotlin", &["*.kt"])],
        )
        .args(&["--name", "kotlin-lint"])
        .roots(RootMode::Outermost, &["pom.xml"])
        .companion_of(&["kotlin"]),
    );
    r.add(
        ServerDef::new(
            "kotlin-missing",
            "Kotlin helper (fake, not installed)",
            "coqo-test-not-installed",
            vec![DocumentFilter::new("kotlin", &["*.kt"])],
        )
        .args(&["--name", "kotlin-missing"])
        .roots(RootMode::Outermost, &["pom.xml"])
        .install(recipe("coqo-test-not-installed"), None)
        .companion_of(&["kotlin"]),
    );
    // Its install fails (the fake installer refuses it).
    r.add(
        ServerDef::new(
            "kotlin-broken",
            "Kotlin broken helper",
            "coqo-test-broken",
            vec![DocumentFilter::new("kotlin", &["*.kt"])],
        )
        .install(recipe("coqo-test-broken"), None)
        .companion_of(&["kotlin"]),
    );
    r.add(
        ServerDef::new(
            "jdtls",
            "Java (fake)",
            "coqod-fake-lsp-server",
            vec![DocumentFilter::new("java", &["*.java"])],
        )
        .args(&["--name", "jdtls"])
        .roots(RootMode::Outermost, &["pom.xml"]),
    );
    r.add(
        ServerDef::new(
            "gopls",
            "Go (fake)",
            "coqo-test-gopls",
            vec![DocumentFilter::new("go", &["*.go"])],
        )
        .install(
            InstallRecipe::GoInstall {
                module: "golang.org/x/tools/gopls".into(),
                version: "v0.0.0".into(),
                bin: "gopls".into(),
                by_go: Vec::new(),
            },
            None,
        ),
    );
    r
}

fn recipe(bin: &str) -> InstallRecipe {
    InstallRecipe::GoInstall {
        module: "example.com/fake".into(),
        version: "v0.0.0".into(),
        bin: bin.into(),
        by_go: Vec::new(),
    }
}

/// "Installs" Go's server by linking the scripted one into the managed bin
/// folder on the manager's `PATH`.
#[derive(Debug)]
struct LinkInstaller {
    bin: PathBuf,
}

impl ServerInstaller for LinkInstaller {
    fn can_install(&self, def: &ServerDef) -> bool {
        def.install.is_some()
    }

    fn install(
        &self,
        def: Arc<ServerDef>,
        progress: InstallProgress,
    ) -> BoxFuture<Result<(), ErrorObject>> {
        let target = self.bin.join(&def.commands[0]);
        Box::pin(async move {
            if def.id == "kotlin-broken" {
                return Err(ErrorObject::internal("the registry is down"));
            }
            progress(Progress {
                token: "install".into(),
                title: "Installing".into(),
                message: None,
                percentage: Some(50),
            });
            std::os::unix::fs::symlink(FAKE, &target)
                .map_err(|e| ErrorObject::internal(e.to_string()))
        })
    }
}

struct Env {
    dir: Arc<tempfile::TempDir>,
    root: PathBuf,
    workspace: WorkspaceId,
    lsp: Arc<LspService>,
    svc: Arc<IntellisenseService>,
    client: Client,
    settings: Arc<SettingsService>,
    shutdown: CancellationToken,
}

impl Drop for Env {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

struct Options {
    installer: Option<Arc<dyn ServerInstaller>>,
    agent_idle: Option<Duration>,
    registry: Option<Registry>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            installer: None,
            agent_idle: Some(Duration::from_secs(3600)),
            registry: None,
        }
    }
}

/// Java's and Kotlin's alternatives, as the built-in registry declares
/// them: the free server, then the IntelliJ server (ADR 0049).
fn declare_jvm(r: &mut Registry) {
    r.declare_alternatives("java", &["jdtls", "intellij-server"]);
    r.declare_alternatives("kotlin", &["kotlin-lsp", "intellij-server"]);
}

/// [`registry`] with JetBrains' IntelliJ server as the built-in one is: one
/// server for Java and Kotlin, a row each (ADR 0047), the user's own (no
/// recipe), run only when picked (ADR 0049). The scripted server stands in
/// for it when `found`.
fn intellij_registry(found: bool) -> Registry {
    let command = if found {
        "coqod-fake-lsp-server"
    } else {
        "coqo-test-intellij-server"
    };
    let mut r = registry();
    r.add(
        ServerDef::new(
            "intellij-server",
            "IntelliJ (fake)",
            command,
            vec![
                DocumentFilter::new("java", &["*.java"]),
                DocumentFilter::new("kotlin", &["*.kt", "*.kts"]),
            ],
        )
        .args(&["--name", "intellij-server"])
        .roots(RootMode::Outermost, &["pom.xml"])
        .needs(
            "Needs JetBrains' IntelliJ server (your license)",
            "https://www.jetbrains.com/help/intellij-vscode/get_started_vs_code.html",
        )
        .per_language()
        .only_when_picked(),
    );
    declare_jvm(&mut r);
    r
}

/// [`registry`] with PHP's two alternatives (ADR 0049), the scripted
/// server for both; Intelephense's command is found only when
/// `intelephense`.
fn php_registry(intelephense: bool) -> Registry {
    let mut r = registry();
    let php = |id: &str, command: &str| {
        ServerDef::new(
            id,
            &format!("PHP ({id}, fake)"),
            command,
            vec![DocumentFilter::new("php", &["*.php"])],
        )
        .args(&["--name", id])
    };
    r.add(php("phpactor", "coqod-fake-lsp-server"));
    r.add(php(
        "intelephense",
        if intelephense {
            "coqod-fake-lsp-server"
        } else {
            "coqo-test-intelephense"
        },
    ));
    r.declare_alternatives("php", &["phpactor", "intelephense"]);
    r
}

impl Env {
    /// A workspace with Kotlin, Java and Go files, its settings files as
    /// given.
    async fn new(user: Option<&str>, repo: Option<&str>, options: Options) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap().join("ws");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("pom.xml"), "<project/>").unwrap();
        std::fs::write(root.join("src/Discount.kt"), "class Discount\n").unwrap();
        std::fs::write(root.join("src/Money.kt"), "class Money\n").unwrap();
        std::fs::write(root.join("src/Checkout.java"), "class Checkout\n").unwrap();
        std::fs::write(root.join("tool.go"), "package main\n").unwrap();
        std::fs::write(root.join("README.md"), "# ws\n").unwrap();
        let config = dir.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        if let Some(text) = user {
            std::fs::write(config.join("settings.toml"), text).unwrap();
        }
        if let Some(text) = repo {
            std::fs::create_dir_all(root.join(".coqo")).unwrap();
            std::fs::write(root.join(".coqo/settings.toml"), text).unwrap();
        }
        std::fs::create_dir_all(dir.path().join("bin")).unwrap();
        Self::start(Arc::new(dir), root, None, options).await
    }

    /// The services over `dir` (again, after a restart).
    async fn start(
        dir: Arc<tempfile::TempDir>,
        root: PathBuf,
        workspace: Option<WorkspaceId>,
        options: Options,
    ) -> Self {
        let data = DataDirs::at(dir.path().join("data"));
        let workspaces = Arc::new(WorkspaceService::open(data.clone()).unwrap());
        let workspace = match workspace {
            Some(id) => id,
            None => {
                workspaces
                    .open_workspace(OpenParams {
                        path: Some(root.to_string_lossy().into_owned()),
                        ..OpenParams::default()
                    })
                    .await
                    .unwrap()
                    .id
            }
        };
        let shutdown = CancellationToken::new();
        let mods = Registries::new();
        coqod::settings::workbench::register(&mods).unwrap();
        let settings = SettingsService::open(
            &dir.path().join("config"),
            Some(mods),
            Some(Arc::clone(&workspaces)),
            Duration::from_millis(20),
            shutdown.clone(),
        );
        let buffers = BufferService::new(
            Arc::clone(&workspaces),
            data.clone(),
            BufferConfig::default(),
        );
        let path = std::env::join_paths([
            Path::new(FAKE).parent().unwrap().to_path_buf(),
            dir.path().join("bin"),
        ])
        .unwrap();
        let lsp = LspService::new(
            ManagerConfig {
                registry: options.registry.unwrap_or_else(registry),
                path_env: Some(path),
                managed_dir: Some(dir.path().join("managed")),
                probe: false,
                idle_after: None,
                ..ManagerConfig::default()
            },
            Arc::clone(&buffers),
            Arc::clone(&workspaces),
            None,
            None,
            shutdown.clone(),
        );
        let svc = IntellisenseService::new(
            Arc::clone(&lsp),
            Arc::clone(&workspaces),
            Some(Arc::clone(&settings)),
            options.installer.unwrap_or_else(|| Arc::new(NoInstaller)),
            IntellisenseConfig {
                sweep_every: Duration::from_secs(3600),
                agent_idle: options.agent_idle,
            },
            shutdown.clone(),
        );
        let router = intellisense::register(Router::new(), Arc::clone(&svc));
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        let (client_io, server_io) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move { server.serve(server_io).await });
        let (client, _notes) = Client::connect(client_io, ClientConfig::new("test", "test"))
            .await
            .unwrap();
        Self {
            dir,
            root,
            workspace,
            lsp,
            svc,
            client,
            settings,
            shutdown,
        }
    }

    /// Stop the daemon's services cleanly and start them again over the
    /// same data and workspace.
    async fn restart(self) -> Self {
        self.restart_with(Options::default()).await
    }

    /// [`restart`](Self::restart) with `options`.
    async fn restart_with(self, options: Options) -> Self {
        let (dir, root, ws) = (
            Arc::clone(&self.dir),
            self.root.clone(),
            self.workspace.clone(),
        );
        self.shutdown.cancel();
        // Every server stopped: the manager's shutdown ran to the end.
        let lsp = Arc::clone(&self.lsp);
        drop(self);
        let deadline = Instant::now() + TIMEOUT;
        let manager = lsp.manager();
        while manager
            .registry()
            .all()
            .iter()
            .any(|d| manager.is_enabled(&ws.0, &d.id))
        {
            assert!(Instant::now() < deadline, "the servers did not stop");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(lsp);
        Self::start(dir, root, Some(ws), options).await
    }

    /// Pick `language`'s server in the user's settings, as Settings does.
    async fn choose(&self, language: &str, server: &str) {
        self.user_setting(
            &intellisense::server_setting(language),
            serde_json::json!(server),
        )
        .await;
    }

    /// Set `key` in the user's settings, as Settings does.
    async fn user_setting(&self, key: &str, value: serde_json::Value) {
        self.settings
            .set(coqo_protocol::methods::settings::SetParams {
                key: key.into(),
                value: Some(value),
                workspace: None,
            })
            .await
            .unwrap();
    }

    async fn list(&self) -> ism::ListResult {
        self.client
            .request::<ism::List>(ListParams {
                workspace: self.workspace.clone(),
            })
            .await
            .unwrap()
    }

    async fn row(&self, language: &str) -> Option<LanguageInfo> {
        self.list()
            .await
            .languages
            .into_iter()
            .find(|l| l.id == language)
    }

    async fn set(&self, language: &str, on: bool) -> LanguageInfo {
        self.client
            .request::<ism::Set>(SetParams {
                workspace: self.workspace.clone(),
                language: language.into(),
                on,
            })
            .await
            .unwrap()
    }

    /// Wait until `language`'s row passes `check`; return it.
    async fn wait_row(
        &self,
        language: &str,
        what: &str,
        check: impl Fn(&LanguageInfo) -> bool,
    ) -> LanguageInfo {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let row = self.row(language).await;
            if let Some(row) = row.as_ref().filter(|r| check(r)) {
                return row.clone();
            }
            assert!(
                Instant::now() < deadline,
                "{language}: {what}; last {row:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn pid(&self, server: &str) -> Option<u32> {
        self.lsp
            .manager()
            .pid_of(&self.workspace.0, server, &self.root)
    }
}

/// Whether process `pid` still runs (a zombie counts as gone).
fn alive(pid: u32) -> bool {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok();
    match status {
        Some(s) => !s
            .lines()
            .any(|l| l.starts_with("State:") && l.contains('Z')),
        // No procfs (macOS): ask the kernel.
        None => {
            let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap());
            nix::sys::signal::kill(pid, None).is_ok()
        }
    }
}

async fn wait_gone(pid: u32) {
    let deadline = Instant::now() + TIMEOUT;
    while alive(pid) {
        assert!(Instant::now() < deadline, "process {pid} still runs");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bolt_lists_the_workspace_languages_off_by_default() {
    let env = Env::new(None, None, Options::default()).await;
    let list = env.list().await;
    let ids: Vec<&str> = list.languages.iter().map(|l| l.id.as_str()).collect();
    // Two rows for mixed Java and Kotlin (ADR 0041), in the registry's
    // order; Markdown has no server.
    assert_eq!(ids, ["kotlin", "java", "go"]);
    let kotlin = &list.languages[0];
    assert_eq!(kotlin.name, "Kotlin");
    assert_eq!(kotlin.files, 2);
    assert!(!kotlin.on);
    assert_eq!(kotlin.source, OnSource::Default);
    assert_eq!(kotlin.state, LanguageState::Sleeping);
    assert!(list.agents_wake, "agents may wake servers by default");
    assert_eq!(list.agent_idle_minutes, 10);
    assert!(!env.lsp.manager().is_enabled(&env.workspace.0, "kotlin-lsp"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn toggling_a_language_off_stops_its_server_and_on_restarts_it() {
    let env = Env::new(None, None, Options::default()).await;
    let on = env.set("kotlin", true).await;
    assert!(on.on);
    assert_eq!(on.source, OnSource::Workspace);
    let ready = env
        .wait_row("kotlin", "ready with memory", |r| {
            r.state == LanguageState::Ready && r.rss_bytes.is_some()
        })
        .await;
    assert_eq!(ready.server_label, "kotlin-lsp");
    let pid = env.pid("kotlin-lsp").expect("kotlin-lsp runs");
    assert!(alive(pid));
    // Java stays asleep.
    assert!(!env.lsp.manager().is_enabled(&env.workspace.0, "jdtls"));

    let off = env.set("kotlin", false).await;
    assert!(!off.on);
    assert_eq!(off.state, LanguageState::Sleeping);
    assert_eq!(off.rss_bytes, None);
    // Its process is gone: the memory is free.
    wait_gone(pid).await;
    assert_eq!(env.pid("kotlin-lsp"), None);

    env.set("kotlin", true).await;
    env.wait_row("kotlin", "ready again", |r| r.state == LanguageState::Ready)
        .await;
    let again = env.pid("kotlin-lsp").expect("kotlin-lsp runs again");
    assert_ne!(again, pid);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_switches_survive_a_restart() {
    let env = Env::new(None, None, Options::default()).await;
    env.set("java", true).await;
    env.wait_row("java", "ready", |r| r.state == LanguageState::Ready)
        .await;

    let env = env.restart().await;
    assert!(!env.lsp.manager().is_enabled(&env.workspace.0, "jdtls"));
    let java = env.row("java").await.unwrap();
    assert!(java.on);
    assert_eq!(java.source, OnSource::Workspace);
    // Listing the workspace started it again.
    assert!(env.lsp.manager().is_enabled(&env.workspace.0, "jdtls"));
    env.wait_row("java", "ready after the restart", |r| {
        r.state == LanguageState::Ready
    })
    .await;
    // "~… when on": the memory it took here before (the scripted server's
    // few megabytes), not the typical figure for JDT LS.
    assert!(java.estimate_bytes.unwrap() < 200 * 1024 * 1024, "{java:?}");
    let kotlin = env.row("kotlin").await.unwrap();
    assert!(!kotlin.on);
    // Never ran here: the typical figure.
    assert_eq!(kotlin.estimate_bytes, Some(1400 * 1024 * 1024));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_repository_and_user_settings_turn_languages_on() {
    let env = Env::new(
        Some("[intellisense]\nkotlin = true\n"),
        Some("[intellisense]\njava = true\n"),
        Options::default(),
    )
    .await;
    let list = env.list().await;
    let kotlin = list.languages.iter().find(|l| l.id == "kotlin").unwrap();
    let java = list.languages.iter().find(|l| l.id == "java").unwrap();
    assert!(kotlin.on);
    assert_eq!(kotlin.source, OnSource::User);
    assert!(java.on);
    assert_eq!(java.source, OnSource::Repository);
    assert!(env.lsp.manager().is_enabled(&env.workspace.0, "jdtls"));
    assert!(env.lsp.manager().is_enabled(&env.workspace.0, "kotlin-lsp"));

    // The bolt's switch wins over the repository's.
    let java = env.set("java", false).await;
    assert!(!java.on);
    assert_eq!(java.source, OnSource::Workspace);
    assert!(!env.lsp.manager().is_enabled(&env.workspace.0, "jdtls"));

    // A repository file edited by hand applies at once.
    std::fs::write(
        env.root.join(".coqo/settings.toml"),
        "[intellisense]\njava = true\nkotlin = false\n",
    )
    .unwrap();
    let kotlin = env
        .wait_row("kotlin", "off by the repository, and asleep", |r| {
            !r.on && r.state == LanguageState::Sleeping
        })
        .await;
    assert_eq!(kotlin.source, OnSource::Repository);
    // Java's switch still says off.
    assert!(!env.row("java").await.unwrap().on);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_wake_a_sleeping_server_only_when_allowed() {
    let env = Env::new(
        None,
        None,
        Options {
            agent_idle: Some(Duration::ZERO),
            ..Options::default()
        },
    )
    .await;
    let kt = env.root.join("src/Discount.kt");

    // Allowed (the default): the call wakes kotlin-lsp.
    let access = env.svc.agent_access(&env.workspace, &kt).await.unwrap();
    assert_eq!(
        access,
        AgentAccess::Woken {
            language: "kotlin".into(),
            server: "kotlin-lsp".into()
        }
    );
    assert!(env.lsp.manager().is_enabled(&env.workspace.0, "kotlin-lsp"));
    let row = env.row("kotlin").await.unwrap();
    assert!(row.woken_by_agent);
    assert!(!row.on, "the user's switch stays off");
    // Idle past the agents' idle time: it sleeps again.
    env.svc.sweep_once().await;
    assert!(!env.lsp.manager().is_enabled(&env.workspace.0, "kotlin-lsp"));
    assert!(!env.row("kotlin").await.unwrap().woken_by_agent);

    // A language that is on is served, and not put to sleep.
    env.set("java", true).await;
    let access = env
        .svc
        .agent_access(&env.workspace, &env.root.join("src/Checkout.java"))
        .await
        .unwrap();
    assert!(matches!(access, AgentAccess::On { .. }), "{access:?}");
    env.svc.sweep_once().await;
    assert!(env.lsp.manager().is_enabled(&env.workspace.0, "jdtls"));

    // Not installed: refused, nothing woken.
    let e = env
        .svc
        .agent_access(&env.workspace, &env.root.join("tool.go"))
        .await
        .unwrap_err();
    assert_eq!(e.reason, RefusalReason::NotInstalled);
    assert!(!env.row("go").await.unwrap().woken_by_agent);

    // Not allowed: a clear refusal, and the server stays asleep.
    std::fs::write(
        env.dir.path().join("config/settings.toml"),
        "[intellisense]\nagents_wake = false\n",
    )
    .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while env.svc.agents_wake() {
        assert!(Instant::now() < deadline, "the setting did not apply");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!env.list().await.agents_wake);
    let e = env.svc.agent_access(&env.workspace, &kt).await.unwrap_err();
    assert_eq!(e.reason, RefusalReason::Off);
    assert_eq!(e.language.as_deref(), Some("kotlin"));
    assert!(
        e.message.starts_with("intellisense is off for Kotlin"),
        "{}",
        e.message
    );
    assert!(!env.lsp.manager().is_enabled(&env.workspace.0, "kotlin-lsp"));

    // A file no server serves.
    let e = env
        .svc
        .agent_access(&env.workspace, &env.root.join("README.md"))
        .await
        .unwrap_err();
    assert_eq!(e.reason, RefusalReason::NoLanguage);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_server_shows_not_installed_and_install_is_a_seam() {
    let env = Env::new(None, None, Options::default()).await;
    let go = env.row("go").await.unwrap();
    assert_eq!(go.state, LanguageState::Missing);
    assert_eq!(go.install.as_ref().unwrap().method, "goInstall");

    // No installer yet (#452): UNSUPPORTED, with what to do instead.
    let e = env
        .client
        .request::<ism::Install>(ism::InstallParams {
            workspace: env.workspace.clone(),
            language: "go".into(),
        })
        .await
        .unwrap_err();
    let e = e.rpc().unwrap();
    assert_eq!(e.code, codes::UNSUPPORTED);
    assert!(e.message.contains("coqo-test-gopls"), "{}", e.message);

    // On, but missing: still "Not installed".
    let go = env.set("go", true).await;
    assert!(go.on);
    assert_eq!(go.state, LanguageState::Missing);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_a_missing_language_on_installs_then_starts_it() {
    let env = Env::new(None, None, Options::default()).await;
    let installer = Arc::new(LinkInstaller {
        bin: env.dir.path().join("bin"),
    });
    // The same workspace with an installer.
    let (dir, root, ws) = (
        Arc::clone(&env.dir),
        env.root.clone(),
        env.workspace.clone(),
    );
    drop(env);
    let env = Env::start(
        dir,
        root,
        Some(ws),
        Options {
            installer: Some(installer),
            ..Options::default()
        },
    )
    .await;
    assert_eq!(env.row("go").await.unwrap().state, LanguageState::Missing);
    env.set("go", true).await;
    env.wait_row("go", "installed and ready", |r| {
        r.state == LanguageState::Ready
    })
    .await;
    assert!(env.lsp.manager().is_enabled(&env.workspace.0, "gopls"));
}

/// An installer that waits for `release` before [`LinkInstaller`]'s install.
#[derive(Debug)]
struct GatedInstaller {
    inner: LinkInstaller,
    release: Arc<tokio::sync::Notify>,
}

impl ServerInstaller for GatedInstaller {
    fn can_install(&self, def: &ServerDef) -> bool {
        self.inner.can_install(def)
    }

    fn install(
        &self,
        def: Arc<ServerDef>,
        progress: InstallProgress,
    ) -> BoxFuture<Result<(), ErrorObject>> {
        let release = Arc::clone(&self.release);
        let install = self.inner.install(def, progress);
        Box::pin(async move {
            release.notified().await;
            install.await
        })
    }
}

/// #658: while a server picked in Settings installs, its row says it is
/// installing, not that it isn't installed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picked_server_being_installed_is_not_said_missing() {
    let env = Env::new(None, None, Options::default()).await;
    let release = Arc::new(tokio::sync::Notify::new());
    let installer = Arc::new(GatedInstaller {
        inner: LinkInstaller {
            bin: env.dir.path().join("bin"),
        },
        release: Arc::clone(&release),
    });
    let (dir, root, ws) = (
        Arc::clone(&env.dir),
        env.root.clone(),
        env.workspace.clone(),
    );
    drop(env);
    // PHP's two alternatives; the picked one, Intelephense, can be installed.
    let mut registry = registry();
    let php = |id: &str, command: &str| {
        ServerDef::new(
            id,
            &format!("PHP ({id}, fake)"),
            command,
            vec![DocumentFilter::new("php", &["*.php"])],
        )
        .args(&["--name", id])
    };
    registry.add(php("phpactor", "coqod-fake-lsp-server"));
    registry.add(
        php("intelephense", "coqo-test-intelephense")
            .install(recipe("coqo-test-intelephense"), None),
    );
    registry.declare_alternatives("php", &["phpactor", "intelephense"]);
    let env = Env::start(
        dir,
        root,
        Some(ws),
        Options {
            installer: Some(installer),
            registry: Some(registry),
            ..Options::default()
        },
    )
    .await;
    env.choose("php", "intelephense").await;
    let row = env.row("php").await.unwrap();
    assert_eq!(row.state, LanguageState::Missing);
    assert!(
        row.message
            .as_deref()
            .is_some_and(|m| m.contains("isn't installed")),
        "{row:?}"
    );
    env.set("php", true).await;
    let row = env
        .wait_row("php", "installing", |r| {
            r.state == LanguageState::Installing
        })
        .await;
    assert!(
        !row.message
            .as_deref()
            .is_some_and(|m| m.contains("isn't installed")),
        "{row:?}"
    );
    release.notify_one();
    env.wait_row("php", "installed and ready", |r| {
        r.state == LanguageState::Ready
    })
    .await;
}

/// #473: turning a language on installs its missing companions too, and
/// starts them. One that fails to install shows in the row's message and
/// does not fail the language.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turning_a_language_on_installs_its_missing_companions() {
    let env = Env::new(None, None, Options::default()).await;
    let installer = Arc::new(LinkInstaller {
        bin: env.dir.path().join("bin"),
    });
    let (dir, root, ws) = (
        Arc::clone(&env.dir),
        env.root.clone(),
        env.workspace.clone(),
    );
    drop(env);
    let env = Env::start(
        dir,
        root,
        Some(ws),
        Options {
            installer: Some(installer),
            ..Options::default()
        },
    )
    .await;
    assert!(
        !env.lsp
            .manager()
            .is_enabled(&env.workspace.0, "kotlin-missing")
    );
    env.set("kotlin", true).await;
    let row = env
        .wait_row("kotlin", "its companion's failure", |r| r.message.is_some())
        .await;
    assert!(
        row.message
            .as_deref()
            .unwrap()
            .contains("Kotlin broken helper"),
        "{row:?}"
    );
    assert_ne!(row.state, LanguageState::Failed);
    // The installed one started; the language runs.
    let deadline = Instant::now() + TIMEOUT;
    while env.pid("kotlin-missing").is_none() {
        assert!(Instant::now() < deadline, "kotlin-missing never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(env.pid("kotlin-lsp").is_some());
    assert!(
        !env.lsp
            .manager()
            .is_enabled(&env.workspace.0, "kotlin-broken")
    );
}

/// [`LinkInstaller`], with the install of `kotlin-broken` (the last
/// companion) held until the test lets it go.
#[derive(Debug)]
struct HeldInstaller {
    inner: LinkInstaller,
    release: Arc<tokio::sync::Semaphore>,
}

impl ServerInstaller for HeldInstaller {
    fn can_install(&self, def: &ServerDef) -> bool {
        self.inner.can_install(def)
    }

    fn install(
        &self,
        def: Arc<ServerDef>,
        progress: InstallProgress,
    ) -> BoxFuture<Result<(), ErrorObject>> {
        let release = Arc::clone(&self.release);
        let held = def.id == "kotlin-broken";
        let install = self.inner.install(def, progress);
        Box::pin(async move {
            if held {
                let _ = release.acquire().await;
            }
            install.await
        })
    }
}

/// #625: a companion starts as soon as it is installed, not once every
/// other companion's install is over (ESLint waited a minute for HTML,
/// CSS, JSON and Emmet).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_companion_starts_as_soon_as_it_is_installed() {
    let env = Env::new(None, None, Options::default()).await;
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let installer = Arc::new(HeldInstaller {
        inner: LinkInstaller {
            bin: env.dir.path().join("bin"),
        },
        release: Arc::clone(&release),
    });
    let (dir, root, ws) = (
        Arc::clone(&env.dir),
        env.root.clone(),
        env.workspace.clone(),
    );
    drop(env);
    let env = Env::start(
        dir,
        root,
        Some(ws),
        Options {
            installer: Some(installer),
            ..Options::default()
        },
    )
    .await;
    env.set("kotlin", true).await;
    // kotlin-missing runs while kotlin-broken's install is still held.
    let deadline = Instant::now() + TIMEOUT;
    while env.pid("kotlin-missing").is_none() {
        assert!(
            Instant::now() < deadline,
            "kotlin-missing waited for the other companion's install"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    release.add_permits(1);
    let row = env
        .wait_row("kotlin", "the held install over", |r| r.message.is_some())
        .await;
    assert!(
        row.message
            .as_deref()
            .is_some_and(|m| m.contains("Kotlin broken helper")),
        "{row:?}"
    );
}

/// [`registry`] with a companion of Go that is installed (`go-lint`) and
/// one that is not (`go-helper`), while gopls itself is missing.
fn go_companions_registry() -> Registry {
    let mut r = registry();
    r.add(
        ServerDef::new(
            "go-lint",
            "Go linter (fake)",
            "coqod-fake-lsp-server",
            vec![DocumentFilter::new("go", &["*.go"])],
        )
        .args(&["--name", "go-lint"])
        .companion_of(&["go"]),
    );
    r.add(
        ServerDef::new(
            "go-helper",
            "Go helper (fake, not installed)",
            "coqo-test-go-helper",
            vec![DocumentFilter::new("go", &["*.go"])],
        )
        .install(recipe("coqo-test-go-helper"), None)
        .companion_of(&["go"]),
    );
    r
}

/// An agent's call that would wake a language whose server is missing is
/// refused, and leaves nothing of the wake running: not its companions
/// either (they started with the wake).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_wake_leaves_no_companion_running() {
    let env = Env::new(
        None,
        None,
        Options {
            registry: Some(go_companions_registry()),
            ..Options::default()
        },
    )
    .await;
    let e = env
        .svc
        .agent_access(&env.workspace, &env.root.join("tool.go"))
        .await
        .unwrap_err();
    assert_eq!(e.reason, RefusalReason::NotInstalled);
    assert!(!env.row("go").await.unwrap().woken_by_agent);
    assert!(!env.lsp.manager().is_enabled(&env.workspace.0, "go-lint"));
}

/// [`LinkInstaller`] that logs what it is asked to install and holds
/// `held`'s install until the test lets it go. One already there is left.
#[derive(Debug)]
struct LoggedInstaller {
    inner: LinkInstaller,
    held: &'static str,
    release: Arc<tokio::sync::Semaphore>,
    asked: Arc<std::sync::Mutex<Vec<String>>>,
}

impl ServerInstaller for LoggedInstaller {
    fn can_install(&self, def: &ServerDef) -> bool {
        self.inner.can_install(def)
    }

    fn install(
        &self,
        def: Arc<ServerDef>,
        progress: InstallProgress,
    ) -> BoxFuture<Result<(), ErrorObject>> {
        self.asked.lock().unwrap().push(def.id.clone());
        let release = Arc::clone(&self.release);
        let held = def.id == self.held;
        let there = self.inner.bin.join(&def.commands[0]).exists();
        let install = self.inner.install(def, progress);
        Box::pin(async move {
            if held {
                let _ = release.acquire().await;
            }
            if there { Ok(()) } else { install.await }
        })
    }
}

/// A language's own server asked for while only its companions install
/// (its copy went missing, or Install was pressed) is installed, not
/// dropped because the language is "installing" already.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn installing_companions_dont_swallow_the_servers_install() {
    let env = Env::new(None, None, Options::default()).await;
    let bin = env.dir.path().join("bin");
    // gopls is installed; its companion go-helper is not.
    std::os::unix::fs::symlink(FAKE, bin.join("coqo-test-gopls")).unwrap();
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let installer = Arc::new(LoggedInstaller {
        inner: LinkInstaller { bin },
        held: "go-helper",
        release: Arc::clone(&release),
        asked: Arc::clone(&asked),
    });
    let (dir, root, ws) = (
        Arc::clone(&env.dir),
        env.root.clone(),
        env.workspace.clone(),
    );
    drop(env);
    let env = Env::start(
        dir,
        root,
        Some(ws),
        Options {
            installer: Some(installer),
            registry: Some(go_companions_registry()),
            ..Options::default()
        },
    )
    .await;
    let wait_asked = |id: &'static str| {
        let asked = Arc::clone(&asked);
        async move {
            let deadline = Instant::now() + TIMEOUT;
            while !asked.lock().unwrap().iter().any(|a| a == id) {
                assert!(
                    Instant::now() < deadline,
                    "{id} was never installed: {:?}",
                    asked.lock().unwrap()
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    // On: only the companion is missing, and its install is held.
    env.set("go", true).await;
    wait_asked("go-helper").await;

    env.client
        .request::<ism::Install>(ism::InstallParams {
            workspace: env.workspace.clone(),
            language: "go".into(),
        })
        .await
        .unwrap();
    // It used to be dropped while go-helper's install ran.
    wait_asked("gopls").await;
    release.add_permits(1);
    env.wait_row("go", "both installs over", |r| {
        r.state == LanguageState::Ready
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn companions_run_with_their_language() {
    let env = Env::new(None, None, Options::default()).await;
    // No row of their own.
    let ids: Vec<String> = env
        .list()
        .await
        .languages
        .into_iter()
        .map(|l| l.id)
        .collect();
    assert!(!ids.iter().any(|i| i.starts_with("kotlin-")), "{ids:?}");
    assert!(
        !env.lsp
            .manager()
            .is_enabled(&env.workspace.0, "kotlin-lint")
    );

    env.set("kotlin", true).await;
    env.wait_row("kotlin", "ready", |r| r.state == LanguageState::Ready)
        .await;
    assert!(
        env.lsp
            .manager()
            .is_enabled(&env.workspace.0, "kotlin-lint")
    );
    let deadline = Instant::now() + TIMEOUT;
    let pid = loop {
        if let Some(pid) = env.pid("kotlin-lint") {
            break pid;
        }
        assert!(Instant::now() < deadline, "kotlin-lint never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // The one not installed is skipped, and the language still runs.
    assert!(
        !env.lsp
            .manager()
            .is_enabled(&env.workspace.0, "kotlin-missing")
    );
    assert!(env.pid("kotlin-lsp").is_some());

    env.set("kotlin", false).await;
    wait_gone(pid).await;
    assert!(
        !env.lsp
            .manager()
            .is_enabled(&env.workspace.0, "kotlin-lint")
    );
}

/// Java and Kotlin share JetBrains' IntelliJ server when both pick it:
/// both rows name it, one process serves both, and it stays up while
/// either is on (#460, ADR 0047). JDT LS and kotlin-lsp stay off.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn java_and_kotlin_share_one_intellij_server_process() {
    let env = Env::new(
        None,
        None,
        Options {
            registry: Some(intellij_registry(true)),
            ..Options::default()
        },
    )
    .await;
    env.choose("java", "intellij-server").await;
    env.choose("kotlin", "intellij-server").await;
    let list = env.list().await;
    let ids: Vec<&str> = list.languages.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["kotlin", "java", "go"]);
    for l in &list.languages[..2] {
        assert_eq!(l.server, "intellij-server", "{}", l.id);
        assert_eq!(l.needs, None, "found: nothing to bring");
    }
    assert_eq!(list.languages[0].extensions, ["kt", "kts"]);
    assert_eq!(list.languages[1].extensions, ["java"]);

    env.set("java", true).await;
    env.wait_row("java", "ready", |r| r.state == LanguageState::Ready)
        .await;
    let pid = env.pid("intellij-server").expect("it runs");
    env.set("kotlin", true).await;
    let kotlin = env
        .wait_row("kotlin", "ready", |r| r.state == LanguageState::Ready)
        .await;
    assert_eq!(kotlin.server, "intellij-server");
    assert_eq!(
        env.pid("intellij-server"),
        Some(pid),
        "one process for both"
    );
    let m = env.lsp.manager();
    assert!(!m.is_enabled(&env.workspace.0, "jdtls"));
    assert!(!m.is_enabled(&env.workspace.0, "kotlin-lsp"));

    // Java off: Kotlin still holds it.
    env.set("java", false).await;
    assert!(m.is_enabled(&env.workspace.0, "intellij-server"));
    assert_eq!(env.pid("intellij-server"), Some(pid));
    // Both off: it stops.
    env.set("kotlin", false).await;
    wait_gone(pid).await;
    assert!(!m.is_enabled(&env.workspace.0, "intellij-server"));
}

/// The IntelliJ server installed but not picked: Automatic runs JDT LS
/// and kotlin-lsp, and with JDT LS not installed, Java offers to install
/// it rather than run the IntelliJ server (ADR 0049).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_installed_intellij_server_runs_only_when_picked() {
    let mut registry = intellij_registry(true);
    let mut jdtls = registry.get("jdtls").unwrap().as_ref().clone();
    jdtls.commands = vec!["coqo-test-jdtls".into()];
    registry.add(jdtls.install(recipe("coqo-test-jdtls"), None));
    let env = Env::new(
        None,
        None,
        Options {
            registry: Some(registry.clone()),
            ..Options::default()
        },
    )
    .await;
    let bin = env.dir.path().join("bin");
    let env = env
        .restart_with(Options {
            installer: Some(Arc::new(LinkInstaller { bin })),
            registry: Some(registry),
            ..Options::default()
        })
        .await;
    let java = env.row("java").await.unwrap();
    assert_eq!(java.server, "jdtls", "not the IntelliJ server found");
    assert_eq!(java.state, LanguageState::Missing);
    assert_eq!(java.needs, None);
    assert_eq!(java.install.as_ref().unwrap().method, "goInstall");
    assert_eq!(java.message, None, "nothing is picked");

    env.set("kotlin", true).await;
    wait_on(&env, "kotlin", "kotlin-lsp").await;
    // Turning Java on installs JDT LS, and runs it.
    env.set("java", true).await;
    wait_on(&env, "java", "jdtls").await;
    assert!(env.dir.path().join("bin/coqo-test-jdtls").exists());
    let m = env.lsp.manager();
    assert!(!m.is_enabled(&env.workspace.0, "intellij-server"));
    assert_eq!(env.pid("intellij-server"), None);
}

/// A picked IntelliJ server that isn't found: the rows say what it needs
/// and that it is picked, and Coqo never installs it: switching them on or
/// asking to install changes nothing (#460), and the free servers, which
/// Coqo could install, are not installed in its place (#515).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_intellij_server_is_the_users_to_bring_never_installed() {
    // An installer that would install anything with a recipe.
    let dir = tempfile::tempdir().unwrap();
    let installer = Arc::new(LinkInstaller {
        bin: dir.path().to_path_buf(),
    });
    let mut registry = Registry::empty();
    for def in intellij_registry(false).all() {
        // Without companions, which Coqo installs with their language
        // (#473): this is about the language's own server.
        if !def.companion_of.is_empty() {
            continue;
        }
        let mut def = def.as_ref().clone();
        // JDT LS and kotlin-lsp are not installed either, and Coqo could
        // install them.
        if def.id != "intellij-server" && def.id != "gopls" {
            def.commands = vec!["coqo-test-missing".into()];
            def = def.install(recipe("coqo-test-missing"), None);
        }
        registry.add(def);
    }
    declare_jvm(&mut registry);
    let env = Env::new(
        None,
        None,
        Options {
            installer: Some(installer),
            registry: Some(registry),
            ..Options::default()
        },
    )
    .await;
    env.choose("java", "intellij-server").await;
    env.choose("kotlin", "intellij-server").await;
    for id in ["java", "kotlin"] {
        let row = env.row(id).await.unwrap();
        assert_eq!(row.server, "intellij-server");
        assert_eq!(row.state, LanguageState::Missing);
        assert_eq!(row.install, None);
        let needs = row.needs.expect("what it needs");
        assert_eq!(
            needs.label,
            "Needs JetBrains' IntelliJ server (your license)"
        );
        assert!(needs.url.starts_with("https://www.jetbrains.com/help/"));
        let message = row.message.expect("the pick says so");
        assert!(
            message.starts_with("intellij-server is picked for ")
                && message.contains("in Settings and isn't installed. Nothing else runs"),
            "{message}"
        );
        // On: still missing, nothing installing.
        let on = env.set(id, true).await;
        assert_eq!(on.state, LanguageState::Missing);
        let e = env
            .client
            .request::<ism::Install>(ism::InstallParams {
                workspace: env.workspace.clone(),
                language: id.into(),
            })
            .await
            .unwrap_err();
        let e = e.rpc().unwrap();
        assert_eq!(e.code, codes::UNSUPPORTED);
        assert!(
            e.message.starts_with("Needs JetBrains' IntelliJ server"),
            "{}",
            e.message
        );
    }
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "nothing installed"
    );
}

/// The user chose the IntelliJ server for Java and Kotlin and has none: the
/// rows say so, and neither JDT LS nor kotlin-lsp starts, though both are
/// installed and would run under Automatic (#515).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_explicit_server_choice_never_falls_back() {
    let user = "[intellisense.java]\nserver = \"intellij-server\"\n\
                [intellisense.kotlin]\nserver = \"intellij-server\"\n";
    let env = Env::new(
        Some(user),
        None,
        Options {
            registry: Some(intellij_registry(false)),
            ..Options::default()
        },
    )
    .await;
    for id in ["java", "kotlin"] {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            // Settings are read in the background.
            let row = env.set(id, true).await;
            if row.server == "intellij-server" {
                assert_eq!(row.state, LanguageState::Missing, "{id}");
                let needs = row.needs.expect("what it needs");
                assert!(needs.label.starts_with("Needs JetBrains' IntelliJ server"));
                assert!(row.message.is_some(), "{id}: the pick says so");
                break;
            }
            assert!(Instant::now() < deadline, "{id}: the choice did not apply");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let m = env.lsp.manager();
    assert!(!m.is_enabled(&env.workspace.0, "jdtls"));
    assert!(!m.is_enabled(&env.workspace.0, "kotlin-lsp"));
    assert!(!m.is_enabled(&env.workspace.0, "intellij-server"));
}

/// Wait until `language`'s row runs `server`, ready, and return the row.
async fn wait_on(env: &Env, language: &str, server: &str) -> LanguageInfo {
    env.wait_row(language, &format!("ready on {server}"), |r| {
        r.server == server && r.state == LanguageState::Ready
    })
    .await
}

/// Picking a JVM row's server in Settings, with both rows on, moves the
/// row at once: under Automatic the free servers run though the IntelliJ
/// server is found; a row that picks it runs it, and the other row keeps
/// its own server rather than reuse it; the old server stops unless the
/// other row still runs it; one process serves both rows when both pick
/// it; Automatic again moves back; and the choice survives a restart
/// (#557, ADR 0049).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_a_jvm_rows_server_moves_it_and_keeps_the_other() {
    let options = || Options {
        registry: Some(intellij_registry(true)),
        ..Options::default()
    };
    let env = Env::new(None, None, options()).await;
    env.set("java", true).await;
    env.set("kotlin", true).await;
    wait_on(&env, "java", "jdtls").await;
    wait_on(&env, "kotlin", "kotlin-lsp").await;
    let m = Arc::clone(env.lsp.manager());
    let ws = env.workspace.0.clone();
    assert!(!m.is_enabled(&ws, "intellij-server"), "not picked");
    let jdtls = env.pid("jdtls").expect("on the project's root");
    let kotlin_lsp = env.pid("kotlin-lsp").expect("on the project's root");

    // Java to the IntelliJ server: Kotlin keeps kotlin-lsp, though the
    // IntelliJ server now runs and serves Kotlin too.
    env.choose("java", "intellij-server").await;
    wait_on(&env, "java", "intellij-server").await;
    wait_gone(jdtls).await;
    let intellij = env.pid("intellij-server").expect("on the project's root");
    let kotlin = env.row("kotlin").await.unwrap();
    assert_eq!(kotlin.server, "kotlin-lsp", "not reused without a pick");
    assert_eq!(env.pid("kotlin-lsp"), Some(kotlin_lsp));

    // Kotlin picks it too: one process for both rows.
    env.choose("kotlin", "intellij-server").await;
    wait_on(&env, "kotlin", "intellij-server").await;
    wait_gone(kotlin_lsp).await;
    assert_eq!(env.pid("intellij-server"), Some(intellij));
    assert!(!m.is_enabled(&ws, "jdtls") && !m.is_enabled(&ws, "kotlin-lsp"));

    // Kotlin back to Automatic: kotlin-lsp; Java holds the IntelliJ server.
    env.choose("kotlin", intellisense::AUTOMATIC).await;
    wait_on(&env, "kotlin", "kotlin-lsp").await;
    assert_eq!(
        wait_on(&env, "java", "intellij-server").await.server,
        "intellij-server"
    );
    assert_eq!(env.pid("intellij-server"), Some(intellij), "Java holds it");

    // The choice and the switches survive a restart.
    let env = env.restart_with(options()).await;
    wait_on(&env, "java", "intellij-server").await;
    wait_on(&env, "kotlin", "kotlin-lsp").await;
    assert_ne!(env.pid("intellij-server"), Some(intellij), "a new daemon");
}

/// PHP's alternatives (ADR 0049): with both installed, Automatic runs
/// Phpactor, the first; picking Intelephense runs only Intelephense; and
/// Automatic again moves back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_runs_the_first_installed_and_a_pick_runs_only_itself() {
    let env = Env::new(
        None,
        None,
        Options {
            registry: Some(php_registry(true)),
            ..Options::default()
        },
    )
    .await;
    std::fs::write(env.root.join("index.php"), "<?php\n").unwrap();
    env.set("php", true).await;
    let row = wait_on(&env, "php", "phpactor").await;
    assert_eq!(row.message, None);
    let m = Arc::clone(env.lsp.manager());
    let ws = env.workspace.0.clone();
    assert!(!m.is_enabled(&ws, "intelephense"));
    let phpactor = env.pid("phpactor").expect("runs");

    env.choose("php", "intelephense").await;
    wait_on(&env, "php", "intelephense").await;
    wait_gone(phpactor).await;
    assert!(!m.is_enabled(&ws, "phpactor"), "only the pick runs");
    let intelephense = env.pid("intelephense").expect("runs");

    env.choose("php", intellisense::AUTOMATIC).await;
    wait_on(&env, "php", "phpactor").await;
    wait_gone(intelephense).await;
    assert!(!m.is_enabled(&ws, "intelephense"));
}

/// A pick that isn't installed says so on its row, and nothing else runs
/// in its place, though Phpactor is installed (#515). Under Automatic the
/// installed one runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_pick_says_so_and_nothing_else_runs() {
    let env = Env::new(
        Some("[intellisense.php]\nserver = \"intelephense\"\n"),
        None,
        Options {
            registry: Some(php_registry(false)),
            ..Options::default()
        },
    )
    .await;
    let row = env.set("php", true).await;
    assert_eq!(row.server, "intelephense");
    assert_eq!(row.state, LanguageState::Missing);
    assert_eq!(row.needs, None);
    assert_eq!(
        row.message.as_deref(),
        Some(
            "intelephense is picked for PHP in Settings and isn't installed. Nothing else \
             runs in its place: install it, or set PHP's server to automatic."
        )
    );
    let m = Arc::clone(env.lsp.manager());
    let ws = env.workspace.0.clone();
    assert!(!m.is_enabled(&ws, "phpactor"));
    assert!(!m.is_enabled(&ws, "intelephense"));

    env.choose("php", intellisense::AUTOMATIC).await;
    let row = wait_on(&env, "php", "phpactor").await;
    assert_eq!(row.message, None);
}

/// The instances `server` has in `env`'s workspace.
async fn instances(env: &Env, server: &str) -> usize {
    env.lsp
        .manager()
        .servers(&env.workspace.0)
        .await
        .into_iter()
        .find(|i| i.id == server)
        .map_or(0, |i| i.instances.len())
}

/// An addition with a marker rule (ADR 0049) starts and stops with its
/// language, but runs only in a project with one of its markers: a file,
/// or a TOML table in a file. Turning the language on installs a missing
/// one only when the workspace has its marker.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conditional_addition_runs_only_with_its_marker() {
    let mut registry = registry();
    registry.add(
        ServerDef::new(
            "kotlin-detekt",
            "Kotlin detekt (fake)",
            "coqod-fake-lsp-server",
            vec![DocumentFilter::new("kotlin", &["*.kt"])],
        )
        .args(&["--name", "kotlin-detekt"])
        .roots(RootMode::Outermost, &["pom.xml"])
        .companion_of(&["kotlin"])
        .only_with(&["detekt.yml", "build.toml#tool.detekt"]),
    );
    registry.add(
        ServerDef::new(
            "kotlin-ktlint",
            "Kotlin ktlint (fake, not installed)",
            "coqo-test-ktlint",
            vec![DocumentFilter::new("kotlin", &["*.kt"])],
        )
        .install(recipe("coqo-test-ktlint"), None)
        .companion_of(&["kotlin"])
        .only_with(&["ktlint.toml"]),
    );
    let env = Env::new(
        None,
        None,
        Options {
            registry: Some(registry.clone()),
            ..Options::default()
        },
    )
    .await;
    let bin = env.dir.path().join("bin");
    let env = env
        .restart_with(Options {
            installer: Some(Arc::new(LinkInstaller { bin })),
            registry: Some(registry),
            ..Options::default()
        })
        .await;
    let m = Arc::clone(env.lsp.manager());
    let ws = env.workspace.0.clone();
    // Turn Kotlin on, and wait for its companions' installs to be over:
    // kotlin-broken's always fails.
    let on = || async {
        env.set("kotlin", true).await;
        env.wait_row("kotlin", "its companions' installs over", |r| {
            r.state == LanguageState::Ready
                && r.message
                    .as_deref()
                    .is_some_and(|m| m.contains("Kotlin broken helper"))
        })
        .await;
    };

    // No marker: it starts with Kotlin, but has no instance; the missing
    // one is not installed.
    on().await;
    assert!(m.is_enabled(&ws, "kotlin-detekt"));
    assert_eq!(instances(&env, "kotlin-detekt").await, 0);
    assert_eq!(instances(&env, "kotlin-lint").await, 1, "unconditional");
    assert!(!env.dir.path().join("bin/coqo-test-ktlint").exists());
    assert!(env.dir.path().join("bin/coqo-test-not-installed").exists());

    // A build file without its table: still none.
    env.set("kotlin", false).await;
    assert!(!m.is_enabled(&ws, "kotlin-detekt"));
    std::fs::write(env.root.join("build.toml"), "[tool.other]\n").unwrap();
    on().await;
    assert_eq!(instances(&env, "kotlin-detekt").await, 0);

    // With the table: it runs on the project's root, and stops with Kotlin.
    env.set("kotlin", false).await;
    std::fs::write(env.root.join("build.toml"), "[tool.detekt]\n").unwrap();
    std::fs::write(env.root.join("ktlint.toml"), "").unwrap();
    on().await;
    assert_eq!(instances(&env, "kotlin-detekt").await, 1);
    let deadline = Instant::now() + TIMEOUT;
    let pid = loop {
        if let Some(pid) = env.pid("kotlin-detekt") {
            break pid;
        }
        assert!(Instant::now() < deadline, "kotlin-detekt never ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // Its marker there, the missing one was installed too.
    assert!(env.dir.path().join("bin/coqo-test-ktlint").exists());
    env.set("kotlin", false).await;
    wait_gone(pid).await;
    assert!(!m.is_enabled(&ws, "kotlin-detekt"));
}

/// "Installs" a server as Coqo does: its recipe's program under the
/// manager's managed folder, here the scripted server.
#[derive(Debug)]
struct ManagedInstaller {
    root: PathBuf,
}

impl ServerInstaller for ManagedInstaller {
    fn can_install(&self, def: &ServerDef) -> bool {
        def.install.is_some()
    }

    fn install(
        &self,
        def: Arc<ServerDef>,
        _progress: InstallProgress,
    ) -> BoxFuture<Result<(), ErrorObject>> {
        let recipe = def.install.clone().unwrap();
        let target = self
            .root
            .join(&def.id)
            .join(recipe.version())
            .join(recipe.entry());
        Box::pin(async move {
            std::fs::create_dir_all(target.parent().unwrap())
                .and_then(|()| std::os::unix::fs::symlink(FAKE, &target))
                .map_err(|e| ErrorObject::internal(e.to_string()))
        })
    }
}

/// #817: an old kotlin-lsp first on `PATH` says its build has expired and
/// exits 7. Kotlin switched on runs it once, then installs Coqo's own and
/// runs that; the row is ready and its tooltip says which copy was
/// skipped and why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_expired_server_on_path_gives_way_to_coqos_own() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new(None, None, Options::default()).await;
    let old = env.dir.path().join("bin/coqo-test-expired-kotlin");
    let runs = env.dir.path().join("old.runs");
    std::fs::write(
        &old,
        format!(
            "#!/bin/sh\necho run >> '{}'\nsleep 0.2\n\
             echo 'WARNING: kotlin-lsp.sh is deprecated and will be removed in a future release. Use bin/intellij-server instead.' >&2\n\
             echo 'This build of kotlin-server has expired.' >&2\n\
             echo 'The IDE will now close.' >&2\n\
             exit 7\n",
            runs.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut r = Registry::empty();
    r.add(
        ServerDef::new(
            "kotlin-lsp",
            "Kotlin (fake)",
            "coqo-test-expired-kotlin",
            vec![DocumentFilter::new("kotlin", &["*.kt", "*.kts"])],
        )
        .args(&["--name", "kotlin-lsp"])
        .roots(RootMode::Outermost, &["pom.xml"])
        .install(recipe("coqo-test-expired-kotlin"), None)
        .expires(coqo_lsp_client::lang::intellij::expired),
    );
    let installer = Arc::new(ManagedInstaller {
        root: env.dir.path().join("managed"),
    });
    let (dir, root, ws) = (
        Arc::clone(&env.dir),
        env.root.clone(),
        env.workspace.clone(),
    );
    drop(env);
    let env = Env::start(
        dir,
        root,
        Some(ws),
        Options {
            installer: Some(installer),
            registry: Some(r),
            ..Options::default()
        },
    )
    .await;
    env.set("kotlin", true).await;
    let row = env
        .wait_row("kotlin", "Coqo's own installed and ready", |r| {
            r.state == LanguageState::Ready
        })
        .await;
    assert_eq!(
        row.note.as_deref(),
        Some(
            format!(
                "Your kotlin-lsp at {} has expired; using Coqo's.",
                old.display()
            )
            .as_str()
        )
    );
    assert!(!row.expired);
    assert_eq!(row.message, None);
    assert!(
        env.dir
            .path()
            .join("managed/kotlin-lsp/v0.0.0/coqo-test-expired-kotlin")
            .exists()
    );
    let runs = std::fs::read_to_string(&runs).unwrap();
    assert_eq!(runs.lines().count(), 1, "run once, never restarted");
}
