// SPDX-License-Identifier: Apache-2.0

//! The real-server smoke suite (#516): per server, the way the user gets
//! there. A real `coqod` opens a copy of a repository fixture, the bolt
//! switches the language on (installing Coqo's pinned server if it is
//! missing), the row must reach `ready` within a budget, and definition and
//! references on a known symbol must find something.
//!
//! Opt-in: `#[ignore]`, and `COQO_REAL_SERVERS=1` (it downloads servers and
//! the fixtures' dependencies). See docs/testing.md.
//!
//! - `COQO_SMOKE_DATA_DIR`: the daemon's data folder, to keep installed
//!   servers between runs (default: one under Cargo's target dir).
//! - `COQO_SMOKE_BUDGET`: seconds to reach `ready`, install included
//!   (default 600).
//!
//! Each test prints one `SMOKE <server> ...` line with its timings, for the
//! PR.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use coqo_client::{CONFIG_DIR_ENV, DATA_DIR_ENV, DaemonPaths, RUNTIME_DIR_ENV, connect};
use coqo_protocol::methods::intellisense::{self as ism, LanguageInfo, LanguageState};
use coqo_protocol::methods::lsp::{self as lspm, AtParams, NavResult, Pos, ReferencesParams};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams, WorkspaceId};
use coqo_protocol::{Client, ClientConfig};

const COQOD: &str = env!("CARGO_BIN_EXE_coqod");

/// One server's case: the fixture, the setting that picks it, and a symbol
/// whose definition and references it must find.
struct Case {
    server: &'static str,
    fixture: &'static str,
    /// `intellisense.<language>.server`, for a language with several.
    choose: Option<(&'static str, &'static str)>,
    /// The free JVM servers need `intellisense.jvm_free_servers` (#515).
    jvm_free: bool,
    path: &'static str,
    /// 0-based line and UTF-8 column of the symbol.
    at: (u32, u32),
}

fn enabled() -> bool {
    if std::env::var_os("COQO_REAL_SERVERS").is_some() {
        return true;
    }
    eprintln!("skipped: set COQO_REAL_SERVERS=1 to run the real-server smoke suite");
    false
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Copy `from` to `to`, without build output: servers write into the
/// project (Maven's `target`, JDT LS's `.project`), never into the repo.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if matches!(
            name.to_str(),
            Some("target" | "build" | ".gradle" | ".idea" | "dist")
        ) {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

/// The daemon; stopped when dropped.
struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn row(client: &Client, workspace: &WorkspaceId, ext: &str) -> LanguageInfo {
    let list = client
        .request::<ism::List>(ism::ListParams {
            workspace: workspace.clone(),
        })
        .await
        .unwrap();
    list.languages
        .into_iter()
        .find(|l| l.extensions.iter().any(|e| e == ext))
        .unwrap_or_else(|| panic!("no language for .{ext}"))
}

/// How many places `r` found. None fails, with what the row says now (a
/// server that went ready and then said what keeps it from working).
async fn found(
    what: &str,
    r: &Result<NavResult, impl std::fmt::Debug>,
    client: &Client,
    workspace: &WorkspaceId,
    ext: &str,
) -> usize {
    match r {
        Ok(r) if !r.locations.is_empty() => r.locations.len(),
        other => {
            let now = row(client, workspace, ext).await;
            panic!(
                "{what} found nothing: {other:?}; the row says {:?}",
                now.message
            )
        }
    }
}

async fn smoke(case: Case) {
    if !enabled() {
        return;
    }
    let budget = Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    );
    let tmp = tempfile::tempdir().unwrap();
    let (run, config, project) = (
        tmp.path().join("run"),
        tmp.path().join("config"),
        tmp.path().join(case.fixture),
    );
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    copy_tree(&repo().join("fixtures").join(case.fixture), &project);
    std::fs::create_dir_all(&config).unwrap();
    let mut settings = String::from("[intellisense]\n");
    if case.jvm_free {
        settings.push_str("jvm_free_servers = true\n");
    }
    if let Some((language, server)) = case.choose {
        settings.push_str(&format!("{language}.server = \"{server}\"\n"));
    }
    std::fs::write(config.join("settings.toml"), settings).unwrap();
    // Kept after the test, beside the servers' own logs.
    std::fs::create_dir_all(&data).unwrap();
    let log = std::fs::File::create(data.join(format!("smoke-{}.log", case.server))).unwrap();
    let daemon = Daemon(
        Command::new(COQOD)
            .args(["--foreground", "--always-on"])
            .env(RUNTIME_DIR_ENV, &run)
            .env(DATA_DIR_ENV, &data)
            .env(CONFIG_DIR_ENV, &config)
            .env("COQO_LOG", "info")
            // The test's own PATH, not the login shell's (issue #505).
            .env(coqo_kernel::shell_env::SHELL_ENV_VAR, "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let paths = DaemonPaths::at(&run);
    let started = Instant::now();
    let client = loop {
        match connect(&paths, ClientConfig::new("coqod-smoke", "test")).await {
            Ok((c, _)) => break c,
            Err(e) => {
                assert!(started.elapsed() < Duration::from_secs(20), "coqod: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    let ws = client
        .request::<wsm::Open>(OpenParams {
            path: Some(project.display().to_string()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    let root = ws.roots[0].id;
    let ext = case.path.rsplit('.').next().unwrap();
    let lang = row(&client, &ws.id, ext).await;
    client
        .request::<ism::Set>(ism::SetParams {
            workspace: ws.id.clone(),
            language: lang.id.clone(),
            on: true,
        })
        .await
        .unwrap();
    // On, and installed if it was missing: it must reach `ready`.
    let t0 = Instant::now();
    let mut last = None;
    let ready = loop {
        let lang = row(&client, &ws.id, ext).await;
        let word = (lang.state, lang.message.clone());
        if last.as_ref() != Some(&word) {
            eprintln!(
                "[{:6.1}s] {} {:?} {:?}",
                t0.elapsed().as_secs_f64(),
                lang.server,
                word.0,
                word.1
            );
            last = Some(word);
        }
        match lang.state {
            LanguageState::Ready => break lang,
            LanguageState::Failed => panic!("{} stopped: {:?}", case.server, lang.message),
            // Not installable here, or its install failed: the row says why.
            LanguageState::Missing if lang.install.is_none() || lang.message.is_some() => {
                panic!("{} can't run here: {:?}", case.server, lang.message)
            }
            _ => {}
        }
        assert!(
            t0.elapsed() < budget,
            "{} not ready after {budget:?}: {lang:?}",
            case.server
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let ready_after = t0.elapsed();
    assert_eq!(
        ready.server, case.server,
        "the language runs another server"
    );
    assert_eq!(
        ready.message, None,
        "ready, but its server says: {:?}",
        ready.message
    );
    let at = Pos::new(case.at.0, case.at.1);
    let t1 = Instant::now();
    let definition = client
        .request::<lspm::Definition>(AtParams {
            workspace: ws.id.clone(),
            root,
            path: case.path.into(),
            at,
            rev: None,
        })
        .await;
    let definition_took = t1.elapsed();
    let definitions = found("definition", &definition, &client, &ws.id, ext).await;
    let t2 = Instant::now();
    let references = client
        .request::<lspm::References>(ReferencesParams {
            workspace: ws.id.clone(),
            root,
            path: case.path.into(),
            at,
            rev: None,
            include_declaration: true,
        })
        .await;
    let references_took = t2.elapsed();
    let references = found("references", &references, &client, &ws.id, ext).await;
    println!(
        "SMOKE {} ready in {:.1}s; definition: {definitions} in {:.2}s; references: {references} in {:.2}s",
        case.server,
        ready_after.as_secs_f64(),
        definition_took.as_secs_f64(),
        references_took.as_secs_f64(),
    );
    drop(daemon);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn smoke_kotlin_lsp() {
    smoke(Case {
        server: "kotlin-lsp",
        fixture: "checkout-service",
        choose: Some(("kotlin", "kotlin-lsp")),
        jvm_free: true,
        // `order.subtotal()`: a Java method, from Kotlin.
        path: "checkout-app/src/main/kotlin/com/acme/checkout/DiscountService.kt",
        at: (18, 30),
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn smoke_jdtls() {
    smoke(Case {
        server: "jdtls",
        fixture: "checkout-service",
        choose: Some(("java", "jdtls")),
        jvm_free: true,
        // `order.applyDiscount(...)`: a Java method in another module (a
        // Kotlin target, `volumeDiscount`, is not JDT LS's to find).
        path: "checkout-app/src/main/java/com/acme/checkout/CheckoutService.java",
        at: (28, 16),
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn smoke_rust_analyzer() {
    smoke(Case {
        server: "rust-analyzer",
        fixture: "rust-workspace",
        choose: None,
        jvm_free: false,
        // `Circle`, from another crate of the workspace.
        path: "crates/app/src/main.rs",
        at: (20, 17),
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn smoke_vtsls() {
    smoke(Case {
        server: "vtsls",
        fixture: "web-storefront",
        choose: None,
        jvm_free: false,
        // An imported name on the first line.
        path: "src/components/Cart.tsx",
        at: (0, 9),
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn smoke_gopls() {
    smoke(Case {
        server: "gopls",
        fixture: "go-service",
        choose: None,
        jvm_free: false,
        // `store.Order`, from another package.
        path: "cmd/server/main.go",
        at: (14, 19),
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn smoke_phpactor() {
    smoke(Case {
        server: "phpactor",
        fixture: "php-app",
        choose: None,
        jvm_free: false,
        path: "app/Services/CheckoutService.php",
        at: (19, 32),
    })
    .await;
}
