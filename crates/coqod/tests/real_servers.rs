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

// ---- Accuracy of navigation without a server (#574) ----------------------

/// Where a sampled identifier is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SiteKind {
    /// `x.name(…)` or `name(…)`.
    Call,
    /// `x.name`.
    Member,
    /// A type's name in use.
    Type,
}

#[derive(Clone, Debug)]
struct Site {
    path: String,
    line: u32,
    /// UTF-8 column (the servers') and character column (the index's).
    col: u32,
    character: u32,
    name: String,
    kind: SiteKind,
}

/// The Java and Kotlin files under `dir`, without build output.
fn jvm_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || matches!(name.as_str(), "target" | "build" | "out") {
            continue;
        }
        if p.is_dir() {
            jvm_files(&p, out);
        } else if name.ends_with(".java") || name.ends_with(".kt") {
            out.push(p);
        }
    }
}

/// The kind of site identifier `n` is, if it is one: a call, a member
/// access or a type in use (not a declaration, an import or a bare name,
/// which is mostly a local).
fn site_kind(n: coqo_syntax::tree_sitter::Node<'_>) -> Option<SiteKind> {
    let parent = n.parent()?;
    let mut up = Some(parent);
    while let Some(u) = up {
        if matches!(
            u.kind(),
            "import_declaration" | "package_declaration" | "import_header" | "package_header"
        ) {
            return None;
        }
        up = u.parent();
    }
    match (n.kind(), parent.kind()) {
        ("type_identifier", _) => Some(SiteKind::Type),
        ("identifier", "method_invocation") if parent.child_by_field_name("name") == Some(n) => {
            Some(SiteKind::Call)
        }
        ("identifier", "field_access") if parent.child_by_field_name("field") == Some(n) => {
            Some(SiteKind::Member)
        }
        ("simple_identifier", "navigation_suffix") => {
            let called = parent
                .parent()
                .and_then(|nav| nav.parent().filter(|c| c.named_child(0) == Some(nav)))
                .is_some_and(|c| c.kind() == "call_expression");
            Some(if called {
                SiteKind::Call
            } else {
                SiteKind::Member
            })
        }
        ("simple_identifier", "call_expression") if parent.named_child(0) == Some(n) => {
            Some(SiteKind::Call)
        }
        _ => None,
    }
}

/// Every call, member access and type reference in the Java and Kotlin
/// files under `root`.
fn sites(root: &Path) -> Vec<Site> {
    let mut files = Vec::new();
    jvm_files(root, &mut files);
    let mut out = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let Ok(text) = std::fs::read_to_string(&f) else {
            continue;
        };
        let lang = coqo_syntax::Language::for_path(&rel).unwrap();
        let doc = coqo_syntax::Document::new(lang, text.clone());
        let decls: std::collections::HashSet<std::ops::Range<usize>> =
            doc.symbols().into_iter().map(|s| s.name_range).collect();
        let mut stack = vec![doc.tree().root_node()];
        while let Some(n) = stack.pop() {
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
            if n.child_count() != 0
                || !matches!(
                    n.kind(),
                    "identifier" | "type_identifier" | "simple_identifier"
                )
                || decls.contains(&n.byte_range())
            {
                continue;
            }
            let Some(kind) = site_kind(n) else { continue };
            let name = &text[n.byte_range()];
            if name == "var" {
                continue;
            }
            let p = n.start_position();
            let line_start = n.start_byte() - p.column;
            out.push(Site {
                path: rel.clone(),
                line: p.row as u32,
                col: p.column as u32,
                character: text[line_start..n.start_byte()].chars().count() as u32,
                name: name.to_owned(),
                kind,
            });
        }
    }
    out.sort_by(|a, b| (&a.path, a.line, a.col).cmp(&(&b.path, b.line, b.col)));
    out
}

/// A deterministic shuffle (xorshift), so a sample is the same each run.
fn shuffle<T>(v: &mut [T], mut seed: u64) {
    for i in (1..v.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        v.swap(i, (seed % (i as u64 + 1)) as usize);
    }
}

#[derive(Default)]
struct Tally {
    n: usize,
    right: usize,
}

impl Tally {
    fn add(&mut self, right: bool) {
        self.n += 1;
        self.right += usize::from(right);
    }

    fn pct(&self) -> String {
        if self.n == 0 {
            return "-".into();
        }
        format!("{:.1}%", 100.0 * self.right as f64 / self.n as f64)
    }
}

/// Top-1 go to definition of the symbol index's resolver (no server)
/// against JDT LS and kotlin-lsp, on sampled call sites (#574). Prints one
/// `ACCURACY` block for the PR and ADR 0043.
///
/// - `COQO_ACCURACY_PROJECT`: a Java/Kotlin project to copy and measure
///   (default: the checkout-service fixture).
/// - `COQO_ACCURACY_SAMPLE`: how many sites (default 300).
/// - `COQO_ACCURACY_COQOD`: another `coqod` binary to measure (a baseline).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn accuracy_jvm() {
    use coqo_protocol::methods::symbols as sm;
    use std::collections::BTreeMap;
    if !enabled() {
        return;
    }
    let budget = Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    );
    let sample: usize = std::env::var("COQO_ACCURACY_SAMPLE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(300);
    let source = std::env::var_os("COQO_ACCURACY_PROJECT")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo().join("fixtures/checkout-service"));
    let coqod = std::env::var_os("COQO_ACCURACY_COQOD")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(COQOD));
    let tmp = tempfile::tempdir().unwrap();
    let (run, config, project) = (
        tmp.path().join("run"),
        tmp.path().join("config"),
        tmp.path().join("project"),
    );
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    copy_tree(&source, &project);
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("settings.toml"),
        "[intellisense]\njvm_free_servers = true\njava.server = \"jdtls\"\nkotlin.server = \"kotlin-lsp\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let log = std::fs::File::create(data.join("accuracy-jvm.log")).unwrap();
    let daemon = Daemon(
        Command::new(&coqod)
            .args(["--foreground", "--always-on"])
            .env(RUNTIME_DIR_ENV, &run)
            .env(DATA_DIR_ENV, &data)
            .env(CONFIG_DIR_ENV, &config)
            .env("COQO_LOG", "info")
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
        match connect(&paths, ClientConfig::new("coqod-accuracy", "test")).await {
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
    let all = sites(&project);
    for ext in ["java", "kt"] {
        if !all.iter().any(|s| s.path.ends_with(&format!(".{ext}"))) {
            continue;
        }
        let lang = row(&client, &ws.id, ext).await;
        client
            .request::<ism::Set>(ism::SetParams {
                workspace: ws.id.clone(),
                language: lang.id.clone(),
                on: true,
            })
            .await
            .unwrap();
        let t0 = Instant::now();
        loop {
            let lang = row(&client, &ws.id, ext).await;
            match lang.state {
                LanguageState::Ready => {
                    eprintln!(
                        "{} ready in {:.1}s",
                        lang.server,
                        t0.elapsed().as_secs_f64()
                    );
                    break;
                }
                LanguageState::Failed => panic!("{} stopped: {:?}", lang.server, lang.message),
                _ => {}
            }
            assert!(t0.elapsed() < budget, "{} not ready: {lang:?}", lang.server);
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    // The index too.
    loop {
        let r = client
            .request::<sm::Search>(sm::SearchParams {
                workspace: ws.id.clone(),
                query: "a".into(),
                kinds: None,
                path: None,
                limit: Some(1),
            })
            .await
            .unwrap();
        if !r.indexing {
            eprintln!("index: {} files, {} definitions", r.files, r.indexed);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut picked = all.clone();
    shuffle(&mut picked, 574);
    eprintln!("{} sites; sampling {}", all.len(), sample.min(all.len()));

    let mut by_case: BTreeMap<String, Tally> = BTreeMap::new();
    let mut by_kind: BTreeMap<String, Tally> = BTreeMap::new();
    let (mut overall, mut inside, mut unique, mut ambiguous, mut resolved_claims) = (
        Tally::default(),
        Tally::default(),
        Tally::default(),
        Tally::default(),
        Tally::default(),
    );
    let (mut lsp_none, mut external, mut false_jumps) = (0usize, 0usize, 0usize);
    let mut took: Vec<Duration> = Vec::new();
    let mut misses: Vec<String> = Vec::new();
    let mut warm = false;
    for site in picked {
        if overall.n >= sample {
            break;
        }
        let at = AtParams {
            workspace: ws.id.clone(),
            root,
            path: site.path.clone(),
            at: Pos::new(site.line, site.col),
            rev: None,
        };
        let mut lsp = client.request::<lspm::Definition>(at.clone()).await;
        // The first answers may wait for the servers to finish loading.
        let mut tries = 0;
        while !warm && tries < 30 && lsp.as_ref().map_or(true, |r| r.locations.is_empty()) {
            tokio::time::sleep(Duration::from_secs(2)).await;
            lsp = client.request::<lspm::Definition>(at.clone()).await;
            tries += 1;
        }
        let lsp = match lsp {
            Ok(r) if !r.locations.is_empty() => r,
            _ => {
                lsp_none += 1;
                continue;
            }
        };
        warm = true;
        let t = Instant::now();
        let ours = client
            .request::<sm::DefinitionAt>(sm::PositionParams {
                workspace: ws.id.clone(),
                root,
                path: site.path.clone(),
                position: coqo_protocol::methods::editor::Position::new(site.line, site.character),
            })
            .await
            .unwrap();
        took.push(t.elapsed());
        let targets: Vec<(String, u32)> = lsp
            .locations
            .iter()
            .filter_map(|l| match &l.target {
                lspm::Target::Workspace { path, .. } => Some((
                    path.clone(),
                    l.selection.as_ref().unwrap_or(&l.range).start.line,
                )),
                _ => None,
            })
            .collect();
        let top = ours.definitions.first();
        if targets.is_empty() {
            // Outside the workspace: right when the index offers nothing.
            external += 1;
            let right = top.is_none();
            if !right {
                false_jumps += 1;
            }
            by_case
                .entry("server's target is a library (no jump is right)".into())
                .or_default()
                .add(right);
            overall.add(right);
            continue;
        }
        let right = top.is_some_and(|d| {
            targets
                .iter()
                .any(|(p, line)| *p == d.path && *line == d.range.start.line)
        });
        overall.add(right);
        inside.add(right);
        by_kind
            .entry(format!("{:?}", site.kind))
            .or_default()
            .add(right);
        let defined = client
            .request::<sm::Search>(sm::SearchParams {
                workspace: ws.id.clone(),
                query: site.name.clone(),
                kinds: None,
                path: None,
                limit: Some(500),
            })
            .await
            .map(|r| r.symbols.iter().filter(|s| s.name == site.name).count())
            .unwrap_or(0);
        if defined == 1 {
            unique.add(right);
        } else {
            ambiguous.add(right);
        }
        let qualified = ours
            .identifier
            .as_ref()
            .is_some_and(|i| i.qualifier.is_some());
        let case = match top.map(|d| d.confidence) {
            None if ours.external => "said library (wrong)".to_owned(),
            None => "no answer".to_owned(),
            Some(sm::Confidence::Local | sm::Confidence::Declaration) => "local".into(),
            Some(c) if ours.resolved => match c {
                sm::Confidence::Member if qualified => "resolved: declared receiver type".into(),
                sm::Confidence::Member => "resolved: enclosing type's member".into(),
                _ => "resolved: imports / package / file".into(),
            },
            Some(_) if defined == 1 => "guess: unique name".into(),
            Some(_) => "guess: ranked (inferred / unknown types)".into(),
        };
        if ours.resolved {
            resolved_claims.add(right);
        }
        by_case.entry(case.clone()).or_default().add(right);
        if !right && misses.len() < 80 {
            misses.push(format!(
                "  {}:{}:{} {} [{case}] ours {:?} vs server {:?}",
                site.path,
                site.line + 1,
                site.col + 1,
                site.name,
                top.map(|d| format!("{}:{}", d.path, d.range.start.line + 1)),
                targets
                    .iter()
                    .map(|(p, l)| format!("{p}:{}", l + 1))
                    .collect::<Vec<_>>(),
            ));
        }
    }
    took.sort();
    let q = |p: f64| {
        took.get(((took.len().max(1) - 1) as f64 * p) as usize)
            .copied()
            .unwrap_or_default()
            .as_secs_f64()
            * 1e3
    };
    println!("ACCURACY {} ({} sites)", source.display(), overall.n);
    println!(
        "  overall top-1: {} ({}/{})",
        overall.pct(),
        overall.right,
        overall.n
    );
    println!(
        "  targets inside the workspace: {} ({}/{})",
        inside.pct(),
        inside.right,
        inside.n
    );
    println!(
        "  unique name: {} of {}; ambiguous name: {} of {}",
        unique.pct(),
        unique.n,
        ambiguous.pct(),
        ambiguous.n
    );
    println!(
        "  answers marked resolved: {} right of {}",
        resolved_claims.pct(),
        resolved_claims.n
    );
    println!("  server's target is a library: {external}; the index jumped anyway: {false_jumps}");
    println!("  sites the server had no answer for (not counted): {lsp_none}");
    for (case, t) in &by_case {
        println!("  {case}: {} ({}/{})", t.pct(), t.right, t.n);
    }
    for (kind, t) in &by_kind {
        println!("  site {kind}: {} ({}/{})", t.pct(), t.right, t.n);
    }
    println!(
        "  symbols/definitionAt through the socket: p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms",
        q(0.5),
        q(0.95),
        q(1.0)
    );
    println!("  misses:");
    for m in &misses {
        println!("{m}");
    }
    drop(daemon);
}
