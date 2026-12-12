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
use coqo_protocol::methods::buffer as bm;
use coqo_protocol::methods::intellisense::{self as ism, LanguageInfo, LanguageState};
use coqo_protocol::methods::lsp::{
    self as lspm, AtParams, DiagnosticsResult, DocParams, Location, NavResult, Pos,
    ReferencesParams, Severity, Target,
};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams, RootId, WorkspaceId};
use coqo_protocol::{Client, ClientConfig};
use futures_util::StreamExt as _;

const COQOD: &str = env!("CARGO_BIN_EXE_coqod");

/// The code graph with each language's server (#1264).
#[path = "real_servers/change_map.rs"]
mod change_map;

/// Mixed Java and Kotlin in a larger Maven reactor (#819).
#[path = "real_servers/jvm_reactor.rs"]
mod jvm_reactor;

/// PHP on Intelephense (#624).
#[path = "real_servers/php.rs"]
mod php;

/// Python's checklist (#628).
#[path = "real_servers/python.rs"]
mod python;

/// One server's case: the fixture, the setting that picks it, and a symbol
/// whose definition and references it must find.
struct Case {
    server: &'static str,
    fixture: &'static str,
    /// `intellisense.<language>.server`, for a language with several.
    choose: Option<(&'static str, &'static str)>,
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
        let kind = entry.file_type().unwrap();
        if kind.is_symlink() {
            // As it is (ripgrep links a folder).
            std::os::unix::fs::symlink(std::fs::read_link(&src).unwrap(), &dst).unwrap();
        } else if kind.is_dir() {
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

fn budget() -> Duration {
    Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    )
}

/// A real `coqod` with a project open in it; stopped when dropped.
struct Running {
    client: Client,
    ws: WorkspaceId,
    root: RootId,
    /// The project's folder.
    project: PathBuf,
    _daemon: Daemon,
    _tmp: tempfile::TempDir,
}

/// Start `coqod` for `server` (its log is `<data>/smoke-<server>.log`) with
/// `settings` under `[intellisense]`, and open `project` in it: a copy of
/// it when `copy`, else the folder itself.
async fn launch(server: &str, project: &Path, copy: bool, settings: &str) -> Running {
    let tmp = tempfile::tempdir().unwrap();
    let (run, config) = (tmp.path().join("run"), tmp.path().join("config"));
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    let project = if copy {
        let to = tmp.path().join(project.file_name().unwrap());
        copy_tree(project, &to);
        to
    } else {
        project.to_path_buf()
    };
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("settings.toml"),
        format!("[intellisense]\n{settings}"),
    )
    .unwrap();
    // Kept after the test, beside the servers' own logs.
    std::fs::create_dir_all(&data).unwrap();
    let log = std::fs::File::create(data.join(format!("smoke-{server}.log"))).unwrap();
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
    Running {
        client,
        root: ws.roots[0].id,
        ws: ws.id,
        project,
        _daemon: daemon,
        _tmp: tmp,
    }
}

/// Turn on the language of `.ext` files in the bolt (installing Coqo's
/// pinned server if it is missing) and wait until its row is `ready`:
/// that row, and how long it took. Panics if it stops, can't run, or is not
/// ready within the budget.
async fn turn_on(r: &Running, ext: &str) -> (LanguageInfo, Duration) {
    let budget = budget();
    let lang = row(&r.client, &r.ws, ext).await;
    r.client
        .request::<ism::Set>(ism::SetParams {
            workspace: r.ws.clone(),
            language: lang.id.clone(),
            on: true,
        })
        .await
        .unwrap();
    // On, and installed if it was missing: it must reach `ready`.
    let t0 = Instant::now();
    let mut last = None;
    loop {
        let lang = row(&r.client, &r.ws, ext).await;
        let word = (lang.state, lang.message.clone(), lang.note.clone());
        if last.as_ref() != Some(&word) {
            eprintln!(
                "[{:6.1}s] {} {:?} {:?}{}",
                t0.elapsed().as_secs_f64(),
                lang.server,
                word.0,
                word.1,
                // Which copy runs and why (#817).
                word.2
                    .as_deref()
                    .map(|n| format!(" note: {n}"))
                    .unwrap_or_default()
            );
            last = Some(word);
        }
        match lang.state {
            LanguageState::Ready => return (lang, t0.elapsed()),
            LanguageState::Failed => panic!("{} stopped: {:?}", lang.server, lang.message),
            // Not installable here, or its install failed: the row says why.
            LanguageState::Missing if lang.install.is_none() || lang.message.is_some() => {
                panic!("{} can't run here: {:?}", lang.server, lang.message)
            }
            _ => {}
        }
        assert!(
            t0.elapsed() < budget,
            "{} not ready after {budget:?}: {lang:?}",
            lang.server
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn smoke(case: Case) {
    if !enabled() {
        return;
    }
    let mut settings = String::new();
    if let Some((language, server)) = case.choose {
        settings.push_str(&format!("{language}.server = \"{server}\"\n"));
    }
    let r = launch(
        case.server,
        &repo().join("fixtures").join(case.fixture),
        true,
        &settings,
    )
    .await;
    let (client, ws, root) = (&r.client, &r.ws, r.root);
    let ext = case.path.rsplit('.').next().unwrap();
    let (ready, ready_after) = turn_on(&r, ext).await;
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
            workspace: ws.clone(),
            root,
            path: case.path.into(),
            at,
            rev: None,
        })
        .await;
    let definition_took = t1.elapsed();
    let definitions = found("definition", &definition, client, ws, ext).await;
    let t2 = Instant::now();
    let references = client
        .request::<lspm::References>(ReferencesParams {
            workspace: ws.clone(),
            root,
            path: case.path.into(),
            at,
            rev: None,
            include_declaration: true,
        })
        .await;
    let references_took = t2.elapsed();
    let references = found("references", &references, client, ws, ext).await;
    println!(
        "SMOKE {} ready in {:.1}s; definition: {definitions} in {:.2}s; references: {references} in {:.2}s",
        case.server,
        ready_after.as_secs_f64(),
        definition_took.as_secs_f64(),
        references_took.as_secs_f64(),
    );
    drop(r);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn smoke_kotlin_lsp() {
    smoke(Case {
        server: "kotlin-lsp",
        fixture: "checkout-service",
        choose: Some(("kotlin", "kotlin-lsp")),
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
        path: "app/Services/CheckoutService.php",
        at: (19, 32),
    })
    .await;
}

// ---- Kotlin's real-server checklist (#82) ---------------------------------

/// Where to check one item: the `nth` (0-based) `needle` in a file, `skip`
/// bytes into it.
#[derive(Clone, Copy, Debug)]
struct KtSpot {
    path: &'static str,
    needle: &'static str,
    nth: usize,
    skip: usize,
}

const fn spot(path: &'static str, needle: &'static str, skip: usize) -> KtSpot {
    KtSpot {
        path,
        needle,
        nth: 0,
        skip,
    }
}

/// One project's checklist: what each item asks, and what it must find.
struct KotlinCase {
    /// The folder, from `fixtures/` (copied) or a path (used in place).
    project: PathBuf,
    copy: bool,
    /// Hover here must say this.
    hover: (KtSpot, &'static str),
    /// Go to definition here lands in this file of the project.
    definition: (KtSpot, &'static str),
    /// Go to definition here lands outside the project: the Kotlin
    /// standard library, a dependency's JAR, the JDK.
    libraries: Vec<(&'static str, KtSpot)>,
    /// References here: at least this many, in at least two files.
    references: (KtSpot, usize),
    /// Go to implementation here finds at least one.
    implementation: KtSpot,
    /// The outline of this file has this symbol.
    outline: (&'static str, &'static str),
    /// Workspace symbols for this query find it.
    workspace_symbol: &'static str,
    /// Completion here offers this label.
    completion: (KtSpot, &'static str),
    /// Signature help here has a signature with this in its label.
    signature: (KtSpot, &'static str),
    /// A line of a class body: the item edits insert before it.
    body_line: KtSpot,
}

impl KotlinCase {
    /// `fixtures/checkout-service`: Maven, Kotlin and Java in two modules.
    fn checkout_service() -> Self {
        const SVC: &str = "checkout-app/src/main/kotlin/com/acme/checkout/DiscountService.kt";
        const MONEY: &str = "checkout-core/src/main/kotlin/com/acme/checkout/pricing/Money.kt";
        const RULE: &str =
            "checkout-core/src/main/kotlin/com/acme/checkout/pricing/DiscountRule.kt";
        Self {
            project: repo().join("fixtures/checkout-service"),
            copy: true,
            hover: (spot(SVC, "roundToCents(discount", 1), "BigDecimal"),
            definition: (spot(SVC, "roundToCents(discount", 1), "Money.kt"),
            libraries: vec![
                ("the Kotlin standard library", spot(SVC, "maxOfOrNull", 1)),
                ("a JAR (Spring)", spot(SVC, "@Service", 1)),
                ("the JDK", spot(SVC, "BigDecimal.ZERO", 1)),
            ],
            references: (spot(MONEY, "fun roundToCents(", 4), 3),
            implementation: spot(RULE, "interface DiscountRule", 10),
            outline: (SVC, "volumeDiscount"),
            workspace_symbol: "DiscountService",
            completion: (spot(SVC, "order.subtotal()", 6), "subtotal"),
            signature: (spot(SVC, "roundToCents(discount", 13), "amount"),
            body_line: spot(SVC, "    fun volumeDiscount(", 0),
        }
    }

    /// sksamuel/hoplite (Gradle, `build.gradle.kts`, 30 modules), cloned
    /// at `COQO_KOTLIN_GRADLE_PROJECT` (checked at dc9bef8).
    fn hoplite(path: PathBuf) -> Self {
        const LOADER: &str = "hoplite-core/src/main/kotlin/com/sksamuel/hoplite/ConfigLoader.kt";
        const DECODER: &str =
            "hoplite-core/src/main/kotlin/com/sksamuel/hoplite/decoder/Decoder.kt";
        Self {
            project: path,
            copy: false,
            hover: (
                spot(LOADER, "ConfigLoaderBuilder.default()", 21),
                "ConfigLoaderBuilder",
            ),
            definition: (
                spot(LOADER, "ConfigLoaderBuilder.default()", 1),
                "ConfigLoaderBuilder.kt",
            ),
            libraries: vec![
                ("the Kotlin standard library", spot(LOADER, "toList()", 1)),
                ("the JDK", spot(LOADER, "java.lang.RuntimeException", 10)),
            ],
            references: (spot(DECODER, "interface Decoder<T>", 10), 3),
            implementation: spot(DECODER, "interface Decoder<T>", 10),
            outline: (LOADER, "loadConfigOrThrow"),
            workspace_symbol: "ConfigLoaderBuilder",
            completion: (spot(LOADER, "ConfigLoaderBuilder.default()", 20), "default"),
            signature: (spot(LOADER, "throw ConfigException(err)", 22), "msg"),
            body_line: spot(LOADER, "  companion object", 0),
        }
    }
}

impl KotlinCase {
    /// spring-petclinic/spring-petclinic-kotlin (Gradle, `build.gradle.kts`
    /// with `jvmToolchain(17)`), cloned at `COQO_KOTLIN_TOOLCHAIN_PROJECT`
    /// (checked at 3ff038c): on a machine without a JDK 17, Coqo installs
    /// one for its toolchain (#687).
    fn petclinic_kotlin(path: PathBuf) -> Self {
        const OWNERS: &str =
            "src/main/kotlin/org/springframework/samples/petclinic/owner/OwnerController.kt";
        const REPO: &str =
            "src/main/kotlin/org/springframework/samples/petclinic/owner/OwnerRepository.kt";
        const BASE: &str =
            "src/main/kotlin/org/springframework/samples/petclinic/model/BaseEntity.kt";
        Self {
            project: path,
            copy: false,
            hover: (spot(OWNERS, "owners.findByLastName", 8), "findByLastName"),
            definition: (
                spot(OWNERS, "owners.findByLastName", 8),
                "OwnerRepository.kt",
            ),
            libraries: vec![
                (
                    "the Kotlin standard library",
                    spot(OWNERS, "results.first()", 8),
                ),
                ("a JAR (Spring)", spot(OWNERS, "@Controller", 1)),
                ("the JDK", spot(BASE, "Serializable {", 1)),
            ],
            references: (spot(REPO, "fun findByLastName(", 4), 2),
            implementation: spot(BASE, "class BaseEntity", 6),
            outline: (OWNERS, "showOwner"),
            workspace_symbol: "OwnerController",
            completion: (spot(OWNERS, "owners.findByLastName", 7), "findByLastName"),
            signature: (spot(OWNERS, "owners.findById(ownerId)", 16), "id"),
            body_line: spot(OWNERS, "    fun showOwner(", 0),
        }
    }
}

/// `spot`'s position in `text`.
fn pos_in(text: &str, s: KtSpot) -> Pos {
    let off = text
        .match_indices(s.needle)
        .nth(s.nth)
        .unwrap_or_else(|| panic!("{:?} not in {}", s.needle, s.path))
        .0
        + s.skip;
    let line = text[..off].matches('\n').count();
    let col = off - text[..off].rfind('\n').map_or(0, |i| i + 1);
    Pos::new(line as u32, col as u32)
}

/// What one item found, for the PR.
struct Outcome {
    item: &'static str,
    ok: bool,
    detail: String,
}

/// Ask `ask` until `good` holds, for up to 90 s: a server answers some
/// requests only once it has analysed the file. What it said last, and
/// whether it was good.
async fn until<T: std::fmt::Debug, F, Fut>(ask: F, good: impl Fn(&T) -> bool) -> (T, bool)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    until_within(Duration::from_secs(90), ask, good).await
}

/// [`until`], for up to `limit`.
async fn until_within<T: std::fmt::Debug, F, Fut>(
    limit: Duration,
    ask: F,
    good: impl Fn(&T) -> bool,
) -> (T, bool)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    let t0 = Instant::now();
    loop {
        let r = ask().await;
        if good(&r) {
            return (r, true);
        }
        if t0.elapsed() > limit {
            return (r, false);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// An open buffer the test edits, as the UI does: unsaved.
struct Buffer {
    id: bm::BufferId,
    replica: bm::ReplicaId,
    rev: u64,
    seq: u64,
    changes: coqo_protocol::Subscription<bm::Changes>,
}

impl Buffer {
    async fn open(r: &Running, path: &str) -> (Self, String) {
        let o = r
            .client
            .request::<bm::Open>(bm::OpenParams {
                workspace: r.ws.clone(),
                root: r.root,
                path: path.into(),
                replica: None,
            })
            .await
            .unwrap();
        let changes = r
            .client
            .subscribe::<bm::Changes>(bm::ChangesParams { buffer: o.buffer }, None)
            .await
            .unwrap();
        (
            Self {
                id: o.buffer,
                replica: o.replica,
                rev: o.rev,
                seq: 0,
                changes,
            },
            o.text,
        )
    }

    /// Replace `range` (UTF-8 offsets) with `text`, and wait until the
    /// daemon has it.
    async fn edit(&mut self, r: &Running, range: std::ops::Range<usize>, text: &str) {
        self.seq += 1;
        r.client
            .notify::<bm::Edit>(bm::EditParams {
                buffer: self.id,
                replica: self.replica.clone(),
                base_rev: self.rev,
                client_seq: self.seq,
                edits: vec![bm::TextEdit::new(range, text)],
            })
            .await
            .unwrap();
        self.rev += 1;
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(20), self.changes.next())
                .await
                .expect("the edit acknowledged")
                .unwrap()
                .unwrap();
            if ev.event.rev >= self.rev {
                return;
            }
        }
    }
}

fn outside(l: &Location) -> bool {
    !matches!(l.target, Target::Workspace { .. })
}

fn doc(r: &Running, path: &str) -> DocParams {
    DocParams {
        workspace: r.ws.clone(),
        root: r.root,
        path: path.into(),
        rev: None,
    }
}

fn at(r: &Running, path: &str, p: Pos) -> AtParams {
    AtParams {
        workspace: r.ws.clone(),
        root: r.root,
        path: path.into(),
        at: p,
        rev: None,
    }
}

fn errors(d: &Result<DiagnosticsResult, impl std::fmt::Debug>) -> Vec<String> {
    d.as_ref()
        .map(|d| {
            d.diagnostics
                .iter()
                .filter(|x| x.severity == Some(Severity::Error))
                .map(|x| x.message.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn has_symbol(symbols: &[lspm::DocumentSymbol], name: &str) -> bool {
    symbols
        .iter()
        .any(|s| s.name.contains(name) || has_symbol(&s.children, name))
}

/// Every item of #82's checklist that the daemon answers, against the real
/// kotlin-lsp, through `coqod` as the UI asks it: the bolt turns Kotlin on
/// (installing kotlin-lsp if missing), then hover, navigation, outline,
/// symbols, completion, signature help, diagnostics, formatting and a crash
/// with unsaved text. Prints a `CHECK <item>: PASS|FAIL …` line per item
/// for the PR, and fails naming every item that did not pass.
async fn kotlin_checklist(case: KotlinCase) {
    let r = launch(
        "kotlin-lsp",
        &case.project,
        case.copy,
        "kotlin.server = \"kotlin-lsp\"\n",
    )
    .await;
    let mut out: Vec<Outcome> = Vec::new();
    let mut note = |item: &'static str, ok: bool, detail: String| {
        println!(
            "CHECK {item}: {} {detail}",
            if ok { "PASS" } else { "FAIL" }
        );
        out.push(Outcome { item, ok, detail });
    };
    let (ready, took) = turn_on(&r, "kt").await;
    note(
        "startup ends in ready",
        ready.message.is_none(),
        format!(
            "in {:.1}s, version {:?}, message {:?}",
            took.as_secs_f64(),
            ready.server_label,
            ready.message
        ),
    );
    let text = |path: &str| std::fs::read_to_string(r.project.join(path)).unwrap();

    // Hover.
    let (s, want) = case.hover;
    let p = pos_in(&text(s.path), s);
    let (h, ok) = until(
        || r.client.request::<lspm::HoverInfo>(at(&r, s.path, p)),
        |h| {
            h.as_ref()
                .is_ok_and(|h| h.hovers.iter().any(|x| x.contents.value.contains(want)))
        },
    )
    .await;
    let shown = h
        .as_ref()
        .ok()
        .and_then(|h| h.hovers.first())
        .map(|x| x.contents.value.chars().take(120).collect::<String>());
    note("hover", ok, format!("{shown:?}"));

    // Definition in the project.
    let (s, file) = case.definition;
    let p = pos_in(&text(s.path), s);
    let t = Instant::now();
    let (d, ok) = until(
        || r.client.request::<lspm::Definition>(at(&r, s.path, p)),
        |d| {
            d.as_ref()
                .is_ok_and(|d| d.locations.iter().any(|l| l.uri.ends_with(file)))
        },
    )
    .await;
    note(
        "definition in the project",
        ok,
        format!(
            "{} ms, {:?}",
            t.elapsed().as_millis(),
            d.map(|d| d.locations.first().map(|l| l.uri.clone()))
        ),
    );

    // Definition into libraries, and their text.
    for (what, s) in &case.libraries {
        let p = pos_in(&text(s.path), *s);
        let (d, ok) = until(
            || r.client.request::<lspm::Definition>(at(&r, s.path, p)),
            |d| d.as_ref().is_ok_and(|d| d.locations.iter().any(outside)),
        )
        .await;
        let mut detail = format!(
            "{:?}",
            d.as_ref()
                .map(|d| d.locations.first().map(|l| l.target.clone()))
        );
        let mut ok = ok;
        if let Ok(d) = &d
            && let Some(l) = d.locations.iter().find(|l| outside(l))
            && let Target::Virtual {
                fetchable: true, ..
            } = &l.target
        {
            let v = r
                .client
                .request::<lspm::VirtualDocument>(lspm::VirtualDocumentParams {
                    workspace: r.ws.clone(),
                    uri: l.uri.clone(),
                    server: l.server.clone(),
                })
                .await;
            ok &= v.as_ref().is_ok_and(|v| !v.text.is_empty());
            detail.push_str(&format!(
                "; text: {:?}",
                v.map(|v| v.text.chars().take(60).collect::<String>())
            ));
        }
        note(
            match *what {
                "the JDK" => "definition into the JDK",
                "a JAR (Spring)" => "definition into a JAR",
                _ => "definition into the Kotlin standard library",
            },
            ok,
            detail,
        );
    }

    // References.
    let (s, at_least) = case.references;
    let p = pos_in(&text(s.path), s);
    let (refs, ok) = until(
        || {
            r.client.request::<lspm::References>(ReferencesParams {
                workspace: r.ws.clone(),
                root: r.root,
                path: s.path.into(),
                at: p,
                rev: None,
                include_declaration: true,
            })
        },
        |x| {
            x.as_ref().is_ok_and(|x| {
                let files: std::collections::BTreeSet<_> =
                    x.locations.iter().map(|l| l.uri.as_str()).collect();
                x.locations.len() >= at_least && files.len() >= 2
            })
        },
    )
    .await;
    note(
        "find references",
        ok,
        format!("{:?}", refs.map(|x| x.locations.len())),
    );

    // Implementation.
    let s = case.implementation;
    let p = pos_in(&text(s.path), s);
    let (imp, ok) = until(
        || r.client.request::<lspm::Implementation>(at(&r, s.path, p)),
        |x| x.as_ref().is_ok_and(|x| !x.locations.is_empty()),
    )
    .await;
    note(
        "go to implementation",
        ok,
        format!(
            "{:?}",
            imp.map(|x| x
                .locations
                .iter()
                .map(|l| l.uri.rsplit('/').next().unwrap_or("").to_owned())
                .collect::<Vec<_>>())
        ),
    );

    // Outline and workspace symbols.
    let (path, name) = case.outline;
    let (o, ok) = until(
        || r.client.request::<lspm::DocumentSymbols>(doc(&r, path)),
        |x| x.as_ref().is_ok_and(|x| has_symbol(&x.symbols, name)),
    )
    .await;
    note(
        "outline (document symbols)",
        ok,
        format!("{:?} symbols", o.map(|x| x.symbols.len())),
    );
    let q = case.workspace_symbol;
    let (w, ok) = until(
        || {
            r.client
                .request::<lspm::WorkspaceSymbols>(lspm::WorkspaceSymbolsParams {
                    workspace: r.ws.clone(),
                    query: q.into(),
                    limit: Some(50),
                })
        },
        |x| {
            x.as_ref().is_ok_and(|x| {
                x.symbols
                    .iter()
                    .any(|s| s.name == q && s.server == "kotlin-lsp")
            })
        },
    )
    .await;
    note(
        "workspace symbols",
        ok,
        format!("{:?} found", w.map(|x| x.symbols.len())),
    );

    // Completion and signature help.
    let (s, label) = case.completion;
    let p = pos_in(&text(s.path), s);
    let (c, ok) = until(
        || {
            r.client
                .request::<lspm::Completion>(lspm::CompletionParams {
                    workspace: r.ws.clone(),
                    root: r.root,
                    path: s.path.into(),
                    at: p,
                    rev: None,
                    trigger: Some(".".into()),
                })
        },
        |x| {
            x.as_ref()
                .is_ok_and(|x| x.items.iter().any(|i| i.label.starts_with(label)))
        },
    )
    .await;
    note(
        "completion",
        ok,
        format!("{:?} items", c.map(|x| x.items.len())),
    );
    let (s, want) = case.signature;
    let p = pos_in(&text(s.path), s);
    let (sh, ok) = until(
        || {
            r.client
                .request::<lspm::SignatureHelpInfo>(at(&r, s.path, p))
        },
        |x| {
            x.as_ref().is_ok_and(|x| {
                x.help
                    .as_ref()
                    .is_some_and(|h| h.signatures.iter().any(|g| g.label.contains(want)))
            })
        },
    )
    .await;
    note(
        "signature help",
        ok,
        format!(
            "{:?}",
            sh.map(|x| x
                .help
                .and_then(|h| h.signatures.first().map(|g| g.label.clone())))
        ),
    );

    // Diagnostics: an error in the unsaved buffer shows, then clears.
    let s = case.body_line;
    let (mut buf, opened) = Buffer::open(&r, s.path).await;
    // Start from the file on disk. A Gradle project is used in place with
    // a kept data directory, so the daemon's journal can bring back the
    // unsaved edits of an earlier run that ended before its last edit was
    // written (the daemon is killed when a run ends).
    let original = std::fs::read_to_string(r.project.join(s.path)).unwrap();
    if opened != original {
        buf.edit(&r, 0..opened.len(), &original).await;
    }
    let line_at = original.find(s.needle).unwrap();
    let bad = "    val coqoBroken: Int = \"no\"\n";
    let (d0, _) = until(
        || r.client.request::<lspm::Diagnostics>(doc(&r, s.path)),
        |d| d.is_ok(),
    )
    .await;
    let before = errors(&d0);
    buf.edit(&r, line_at..line_at, bad).await;
    let t = Instant::now();
    let (d, shown) = until(
        || r.client.request::<lspm::Diagnostics>(doc(&r, s.path)),
        |d| errors(d).len() > before.len(),
    )
    .await;
    let shown_in = t.elapsed();
    let new: Vec<String> = errors(&d)
        .into_iter()
        .filter(|e| !before.contains(e))
        .collect();
    buf.edit(&r, line_at..line_at + bad.len(), "").await;
    let (d, cleared) = until(
        || r.client.request::<lspm::Diagnostics>(doc(&r, s.path)),
        |d| errors(d).len() <= before.len(),
    )
    .await;
    note(
        "diagnostics appear and clear",
        shown && cleared,
        format!(
            "{new:?} in {} ms; before {before:?}; after {:?}",
            shown_in.as_millis(),
            errors(&d)
        ),
    );

    // Format document: a badly spaced line comes back formatted.
    let messy = "    fun   coqoMessy( )  :Int=1\n";
    buf.edit(&r, line_at..line_at, messy).await;
    let messy_line = original[..line_at].matches('\n').count() as u32;
    let (f, ok) = until(
        || {
            r.client.request::<lspm::Format>(lspm::FormatParams {
                workspace: r.ws.clone(),
                root: r.root,
                path: s.path.into(),
                range: None,
                rev: None,
                tab_size: 4,
                insert_spaces: true,
                file_indent: true,
                apply: false,
            })
        },
        |x| {
            x.as_ref().is_ok_and(|x| {
                x.edits
                    .iter()
                    .any(|e| e.range.start.line <= messy_line && e.range.end.line >= messy_line)
            })
        },
    )
    .await;
    note(
        "format document",
        ok,
        format!("{:?}", f.map(|x| (x.server, x.edits.len(), x.problems))),
    );
    buf.edit(&r, line_at..line_at + messy.len(), "").await;

    // A crash: the server comes back with the unsaved text.
    let probe = "    fun coqoUnsavedProbe(): Int = 42\n";
    buf.edit(&r, line_at..line_at, probe).await;
    let pid = {
        let servers = r
            .client
            .request::<lspm::Servers>(lspm::ServersParams {
                workspace: r.ws.clone(),
            })
            .await
            .unwrap();
        servers
            .servers
            .iter()
            .find(|s| s.id == "kotlin-lsp")
            .and_then(|s| s.instances.first())
            .and_then(|i| i.pid)
    };
    let mut ok = false;
    let mut detail = format!("pid {pid:?}");
    if let Some(pid) = pid {
        let killed = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success());
        let t = Instant::now();
        // Down, then up again.
        let (_, went) = until(
            || async {
                r.client
                    .request::<lspm::Servers>(lspm::ServersParams {
                        workspace: r.ws.clone(),
                    })
                    .await
                    .unwrap()
                    .servers
                    .into_iter()
                    .find(|s| s.id == "kotlin-lsp")
                    .and_then(|s| s.instances.first().and_then(|i| i.pid))
            },
            |now| *now != Some(pid),
        )
        .await;
        // A restarted server imports the project again, as at startup, so
        // it gets the startup's budget.
        let (row_now, back) = until_within(
            budget(),
            || row(&r.client, &r.ws, "kt"),
            |l| l.state == LanguageState::Ready,
        )
        .await;
        let (o, sees) = until(
            || r.client.request::<lspm::DocumentSymbols>(doc(&r, s.path)),
            |x| {
                x.as_ref()
                    .is_ok_and(|x| has_symbol(&x.symbols, "coqoUnsavedProbe"))
            },
        )
        .await;
        ok = killed && went && back && sees;
        detail = format!(
            "killed {killed}, restarted {went}, ready again {back} in {:.1}s ({:?}), \
             sees the unsaved text {sees} ({:?} symbols)",
            t.elapsed().as_secs_f64(),
            row_now.message,
            o.map(|x| x.symbols.len())
        );
    }
    note("crash: back with the unsaved text", ok, detail);
    buf.edit(&r, line_at..line_at + probe.len(), "").await;

    let failed: Vec<String> = out
        .iter()
        .filter(|o| !o.ok)
        .map(|o| format!("{}: {}", o.item, o.detail))
        .collect();
    assert!(failed.is_empty(), "failed: {failed:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn kotlin_checklist_maven() {
    if !enabled() {
        return;
    }
    kotlin_checklist(KotlinCase::checkout_service()).await;
}

/// A real open-source Gradle project with `build.gradle.kts`: clone
/// sksamuel/hoplite shallowly outside the repository and set
/// `COQO_KOTLIN_GRADLE_PROJECT` to it. Its first import downloads Gradle,
/// a JDK 11 toolchain and the dependencies.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn kotlin_checklist_gradle() {
    if !enabled() {
        return;
    }
    let Some(path) = std::env::var_os("COQO_KOTLIN_GRADLE_PROJECT") else {
        eprintln!("skipped: set COQO_KOTLIN_GRADLE_PROJECT to a clone of sksamuel/hoplite");
        return;
    };
    kotlin_checklist(KotlinCase::hoplite(PathBuf::from(path))).await;
}

/// A Gradle build that pins a toolchain the machine lacks (#687): clone
/// spring-petclinic-kotlin outside the repository and set
/// `COQO_KOTLIN_TOOLCHAIN_PROJECT` to it. Without a JDK 17, Coqo installs
/// one under `<data>/runtimes/jdk/17` before kotlin-lsp starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn kotlin_checklist_toolchain() {
    if !enabled() {
        return;
    }
    let Some(path) = std::env::var_os("COQO_KOTLIN_TOOLCHAIN_PROJECT") else {
        eprintln!(
            "skipped: set COQO_KOTLIN_TOOLCHAIN_PROJECT to a clone of spring-petclinic-kotlin"
        );
        return;
    };
    kotlin_checklist(KotlinCase::petclinic_kotlin(PathBuf::from(path))).await;
}

/// A Maven import that fails (a pom.xml that is not XML) ends ready, and
/// the row says the import failed: before #82 it read plain "ready", and
/// every click found nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn kotlin_failed_import_is_said() {
    if !enabled() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("broken-pom");
    let fixture = repo().join("fixtures/checkout-service");
    std::fs::create_dir_all(project.join(".mvn/wrapper")).unwrap();
    std::fs::create_dir_all(project.join("src/main/kotlin")).unwrap();
    std::fs::copy(fixture.join("mvnw"), project.join("mvnw")).unwrap();
    std::fs::copy(
        fixture.join(".mvn/wrapper/maven-wrapper.properties"),
        project.join(".mvn/wrapper/maven-wrapper.properties"),
    )
    .unwrap();
    std::fs::write(
        project.join("pom.xml"),
        "<project><modelVersion>4.0.0</modelVersion><groupId>a</groupId>\n",
    )
    .unwrap();
    std::fs::write(
        project.join("src/main/kotlin/Main.kt"),
        "fun main() = println(\"hi\")\n",
    )
    .unwrap();
    let r = launch(
        "kotlin-lsp-failed",
        &project,
        false,
        "kotlin.server = \"kotlin-lsp\"\n",
    )
    .await;
    let (ready, took) = turn_on(&r, "kt").await;
    println!(
        "CHECK a failed import is said: {:.1}s, {:?}",
        took.as_secs_f64(),
        ready.message
    );
    let m = ready.message.unwrap_or_default();
    assert!(m.contains("Maven import of the project failed"), "{m}");
}

// ---- The real-server checklist for Rust (#623) ---------------------------

/// The sites of one Rust file the checklist asks about: method calls (at
/// the name, just after the dot), the inside of call argument lists, names
/// in paths and types, and where the first function's body starts.
struct RustSites {
    calls: Vec<Spot>,
    arguments: Vec<Spot>,
    names: Vec<Spot>,
    /// Byte offset just after the first function body's `{`, and the
    /// indentation of its first statement.
    body: Option<(usize, String)>,
}

fn rust_sites(text: &str) -> RustSites {
    let lang = coqo_syntax::Language::for_path("a.rs").unwrap();
    let doc = coqo_syntax::Document::new(lang, text.to_owned());
    let pos = |p: coqo_syntax::tree_sitter::Point| Pos::new(p.row as u32, p.column as u32);
    let mut out = RustSites {
        calls: Vec::new(),
        arguments: Vec::new(),
        names: Vec::new(),
        body: None,
    };
    let mut stack = vec![doc.tree().root_node()];
    let mut nodes = Vec::new();
    while let Some(n) = stack.pop() {
        nodes.push(n);
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
    }
    nodes.sort_by_key(|n| n.start_byte());
    for n in nodes {
        let name = &text[n.byte_range()];
        match n.kind() {
            "call_expression" => {
                let Some(f) = n.child_by_field_name("function") else {
                    continue;
                };
                if f.kind() == "field_expression"
                    && let Some(m) = f.child_by_field_name("field")
                {
                    out.calls.push(Spot {
                        what: format!("call {}", &text[m.byte_range()]),
                        at: pos(m.start_position()),
                    });
                }
                if let Some(args) = n.child_by_field_name("arguments")
                    && args.named_child_count() > 0
                {
                    let mut p = args.start_position();
                    p.column += 1;
                    out.arguments.push(Spot {
                        what: format!("arguments of {}", &text[f.byte_range()]),
                        at: pos(p),
                    });
                }
            }
            "type_identifier" => out.names.push(Spot {
                what: format!("type {name}"),
                at: pos(n.start_position()),
            }),
            // A path's last segment (`HashMap::new`, a name in a `use`).
            "scoped_identifier" | "scoped_type_identifier" => {
                if let Some(last) = n.child_by_field_name("name") {
                    out.names.push(Spot {
                        what: format!("path {name}"),
                        at: pos(last.start_position()),
                    });
                }
            }
            "function_item" if out.body.is_none() => {
                let Some(body) = n.child_by_field_name("body") else {
                    continue;
                };
                let mut c = body.walk();
                let Some(first) = body
                    .named_children(&mut c)
                    .find(|c| !c.kind().ends_with("comment"))
                else {
                    continue;
                };
                let line_start = text[..first.start_byte()].rfind('\n').map_or(0, |i| i + 1);
                let indent = text[line_start..first.start_byte()].to_owned();
                if indent.trim().is_empty() && line_start > body.start_byte() {
                    out.body = Some((body.start_byte() + 1, indent));
                }
            }
            _ => {}
        }
    }
    out
}

/// The Rust files under `dir`, without build output.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if !matches!(e.file_name().to_str(), Some("target" | ".git")) {
                rust_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// The traits declared under `root`: their file, name, and the name's
/// position.
fn rust_traits(root: &Path) -> Vec<(String, String, Pos)> {
    let mut files = Vec::new();
    rust_files(root, &mut files);
    files.sort();
    let lang = coqo_syntax::Language::for_path("a.rs").unwrap();
    let mut out = Vec::new();
    for f in &files {
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        let doc = coqo_syntax::Document::new(lang, text.clone());
        let mut stack = vec![doc.tree().root_node()];
        while let Some(n) = stack.pop() {
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
            if n.kind() == "trait_item"
                && let Some(name) = n.child_by_field_name("name")
            {
                let p = name.start_position();
                out.push((
                    f.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    text[name.byte_range()].to_owned(),
                    Pos::new(p.row as u32, p.column as u32),
                ));
            }
        }
    }
    out
}

/// Where a Rust location points: the project, std (`rust-src`), a crate of
/// the cargo registry (or a git dependency), another file.
fn rust_target_kind(l: &lspm::Location) -> &'static str {
    match &l.target {
        lspm::Target::Workspace { .. } => "project",
        lspm::Target::External { path } => {
            let path = path.replace('\\', "/");
            if path.contains("/lib/rustlib/src/rust/library/") {
                "std"
            } else if path.contains("/registry/src/") || path.contains("/git/checkouts/") {
                "registry"
            } else {
                "external file"
            }
        }
        lspm::Target::Virtual { .. } => "virtual",
    }
}

/// Follow the row of `.ext` like [`settle`], noting the states and the work
/// in progress it showed on the way.
async fn settle_noting(
    client: &Client,
    ws: &WorkspaceId,
    ext: &str,
    budget: Duration,
) -> (LanguageInfo, Duration, Vec<String>) {
    let t0 = Instant::now();
    let mut last = None;
    let mut seen: Vec<String> = Vec::new();
    loop {
        let lang = row(client, ws, ext).await;
        let progress = lang
            .progress
            .as_ref()
            .map(|p| format!("{} {}", p.title, p.message.as_deref().unwrap_or("")));
        let word = (lang.state, lang.message.clone(), progress);
        if last.as_ref() != Some(&word) {
            eprintln!(
                "[{:6.1}s] {} {:?} {:?} progress {:?}",
                t0.elapsed().as_secs_f64(),
                lang.server,
                word.0,
                word.1,
                word.2
            );
            let state = format!("{:?}", lang.state);
            if seen.last() != Some(&state) {
                seen.push(state);
            }
            if let Some(p) = &lang.progress
                && !seen.contains(&p.title)
            {
                seen.push(p.title.clone());
            }
            last = Some(word);
        }
        let settled = match lang.state {
            LanguageState::Ready | LanguageState::Failed => true,
            LanguageState::Missing => lang.install.is_none() || lang.message.is_some(),
            _ => false,
        };
        if settled || t0.elapsed() >= budget {
            return (lang, t0.elapsed(), seen);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The real-server checklist of #623 for rust-analyzer, through a real
/// `coqod`, as the UI asks: the bolt installs (or finds) the server and
/// starts it, one instance at the Cargo workspace's root, *Indexing* until
/// it has loaded the project (build scripts and proc macros included), then
/// outline, workspace symbols, definition (the project, std, a registry
/// crate), hover, references, implementation, completion, signature help,
/// diagnostics on unsaved text, format (rustfmt), and a crash with unsaved
/// text. It prints a `CHECK` line per item and fails naming the ones that
/// failed.
///
/// - `COQO_CHECKLIST_PROJECT`: a Cargo project to copy and check (default:
///   `fixtures/rust-workspace`).
/// - `COQO_CHECKLIST_FILE`: the Rust file in it to check (default: the
///   fixture's `crates/app/src/main.rs`).
/// - `COQO_CHECKLIST_SETTINGS`: the user's `settings.toml`, such as
///   `[lsp.rust-analyzer]` options.
/// - `COQO_SMOKE_DATA_DIR`, `COQO_SMOKE_BUDGET`: as for the smoke tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn checklist_rust_analyzer() {
    use coqo_protocol::methods::buffer as bufm;
    use futures_util::StreamExt as _;
    if !enabled() {
        return;
    }
    let budget = Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    );
    let ask = Duration::from_secs(60);
    let source = std::env::var_os("COQO_CHECKLIST_PROJECT")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo().join("fixtures/rust-workspace"));
    let file =
        std::env::var("COQO_CHECKLIST_FILE").unwrap_or_else(|_| "crates/app/src/main.rs".into());
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    copy_tree(&source, &project);
    let settings = std::env::var("COQO_CHECKLIST_SETTINGS").unwrap_or_default();
    let (daemon, client) = daemon_on(tmp.path(), &data, &settings, "checklist-rust-analyzer").await;
    let mut checks = Checks::default();
    let ws = client
        .request::<wsm::Open>(OpenParams {
            path: Some(project.display().to_string()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    let root = ws.roots[0].id;
    let wid = ws.id.clone();
    let ra_info = async || {
        client
            .request::<lspm::Servers>(lspm::ServersParams {
                workspace: wid.clone(),
            })
            .await
            .unwrap()
            .servers
            .into_iter()
            .find(|s| s.id == "rust-analyzer")
            .expect("rust-analyzer is registered")
    };

    // 1. The bolt installs the server (or finds it), and startup ends.
    let before = row(&client, &wid, "rs").await;
    client
        .request::<ism::Set>(ism::SetParams {
            workspace: wid.clone(),
            language: before.id.clone(),
            on: true,
        })
        .await
        .unwrap();
    let (ready, took, seen) = settle_noting(&client, &wid, "rs", budget).await;
    let info = ra_info().await;
    checks.add(
        "install",
        ready.server == "rust-analyzer" && ready.state != LanguageState::Missing,
        format!(
            "runs {}; before: {:?}, install {:?}; command {:?}",
            ready.server, before.state, before.install, info.command
        ),
    );
    checks.add(
        "startup ends",
        ready.state == LanguageState::Ready && ready.message.is_none(),
        format!(
            "{:?} after {:.1}s, message {:?}; on the way: {seen:?}",
            ready.state,
            took.as_secs_f64(),
            ready.message
        ),
    );
    assert_eq!(
        ready.state,
        LanguageState::Ready,
        "rust-analyzer never got ready: {ready:?}"
    );

    // The file, open as the UI opens it.
    let opened = client
        .request::<bufm::Open>(bufm::OpenParams {
            workspace: wid.clone(),
            root,
            path: file.clone(),
            replica: None,
        })
        .await
        .unwrap();
    let mut watching = client
        .subscribe::<bufm::Changes>(
            bufm::ChangesParams {
                buffer: opened.buffer,
            },
            None,
        )
        .await
        .unwrap();
    // One instance, at the Cargo workspace's root, serves every member.
    let workspace_root = std::fs::read_to_string(project.join("Cargo.toml"))
        .is_ok_and(|t| t.lines().any(|l| l.trim_start().starts_with("[workspace")));
    let roots: Vec<String> = ra_info()
        .await
        .instances
        .iter()
        .map(|i| i.root.clone())
        .collect();
    checks.add(
        "one instance at the workspace root",
        !workspace_root || (roots.len() == 1 && Path::new(&roots[0]) == project.as_path()),
        format!("a [workspace] at the top: {workspace_root}; instances at {roots:?}"),
    );
    let text = opened.text.clone();
    let sites = rust_sites(&text);
    let at = |p: Pos, rev: Option<u64>| AtParams {
        workspace: wid.clone(),
        root,
        path: file.clone(),
        at: p,
        rev,
    };
    let doc = |rev: Option<u64>| lspm::DocParams {
        workspace: wid.clone(),
        root,
        path: file.clone(),
        rev,
    };

    // 2. Outline and workspace symbols.
    let outline = ask_until(
        ask,
        || client.request::<lspm::DocumentSymbols>(doc(None)),
        |r| r.as_ref().is_ok_and(|r| !r.symbols.is_empty()),
    )
    .await;
    let named = outline
        .as_ref()
        .ok()
        .and_then(|o| {
            o.symbols.iter().find(|s| {
                matches!(
                    s.kind,
                    lspm::SymbolKind::Struct
                        | lspm::SymbolKind::Enum
                        | lspm::SymbolKind::Interface
                        | lspm::SymbolKind::Function
                )
            })
        })
        .map(|s| s.name.clone());
    checks.add(
        "outline",
        named.is_some(),
        format!(
            "{} symbols: {:?}",
            outline.as_ref().map_or(0, |o| o.symbols.len()),
            outline.as_ref().ok().map(|o| o
                .symbols
                .iter()
                .take(5)
                .map(|s| (s.name.clone(), s.kind))
                .collect::<Vec<_>>())
        ),
    );
    if let Some(name) = named {
        let found = ask_until(
            ask,
            || {
                client.request::<lspm::WorkspaceSymbols>(lspm::WorkspaceSymbolsParams {
                    workspace: wid.clone(),
                    query: name.clone(),
                    limit: Some(50),
                })
            },
            |r| {
                r.as_ref()
                    .is_ok_and(|r| r.symbols.iter().any(|s| s.name == name))
            },
        )
        .await;
        let hit = found.as_ref().ok().and_then(|r| {
            r.symbols.iter().find(|s| {
                s.name == name
                    && matches!(&s.target, lspm::Target::Workspace { path, .. } if *path == file)
            })
        });
        checks.add(
            "workspace symbols",
            hit.is_some(),
            format!(
                "{name}: {:?}",
                found.as_ref().map(|r| r
                    .symbols
                    .iter()
                    .take(3)
                    .map(|s| (s.name.clone(), s.target.clone()))
                    .collect::<Vec<_>>())
            ),
        );
    }

    // 3. Definition: into the project, std, a registry crate.
    let registry_deps = std::fs::read_to_string(project.join("Cargo.lock"))
        .is_ok_and(|t| t.contains("source = \"registry+"));
    let mut project_site: Option<(Spot, lspm::Location)> = None;
    let mut std_site: Option<(Spot, lspm::Location)> = None;
    let mut registry: Option<(Spot, lspm::Location)> = None;
    let mut misses = Vec::new();
    // In the file's order: a registry crate is often used in only a few
    // places.
    let mut spots: Vec<&Spot> = sites.calls.iter().chain(&sites.names).collect();
    spots.sort_by_key(|s| (s.at.line, s.at.col));
    for spot in spots.into_iter().take(400) {
        if project_site.is_some() && std_site.is_some() && (registry.is_some() || !registry_deps) {
            break;
        }
        let r = client.request::<lspm::Definition>(at(spot.at, None)).await;
        let Some(l) = r.as_ref().ok().and_then(|r| r.locations.first()) else {
            if misses.len() < 5 {
                misses.push(format!("{} → {}", spot.what, listed(&r)));
            }
            continue;
        };
        let slot = match rust_target_kind(l) {
            "project" => &mut project_site,
            "std" => &mut std_site,
            "registry" => &mut registry,
            other => {
                if misses.len() < 5 {
                    misses.push(format!("{} → {other} {}", spot.what, describe(l)));
                }
                continue;
            }
        };
        if slot.is_none() {
            *slot = Some((spot.clone(), l.clone()));
        }
    }
    if !misses.is_empty() {
        eprintln!("definitions that went nowhere: {misses:?}");
    }
    let show = |s: &Option<(Spot, lspm::Location)>| {
        s.as_ref().map_or_else(
            || "no site found".to_owned(),
            |(spot, l)| {
                format!(
                    "{} at {}:{} → {}:{}",
                    spot.what,
                    spot.at.line + 1,
                    spot.at.col + 1,
                    describe(l),
                    l.range.start.line + 1
                )
            },
        )
    };
    checks.add(
        "definition in the project",
        project_site.is_some(),
        show(&project_site),
    );
    // Outside the workspace the UI opens the file from disk, read-only.
    let readable = |s: &Option<(Spot, lspm::Location)>| {
        s.as_ref().is_some_and(|(_, l)| {
            matches!(&l.target, lspm::Target::External { path }
                if std::fs::read_to_string(path).is_ok_and(|t| !t.is_empty()))
        })
    };
    checks.add("definition into std", readable(&std_site), show(&std_site));
    if registry_deps {
        checks.add(
            "definition into a registry crate",
            readable(&registry),
            show(&registry),
        );
    } else {
        eprintln!("CHECK definition into a registry crate: n/a — no registry dependencies");
    }

    // 4. Hover, references and implementation.
    if let Some((spot, _)) = &project_site {
        let hover = ask_until(
            ask,
            || client.request::<lspm::HoverInfo>(at(spot.at, None)),
            |r| r.as_ref().is_ok_and(|r| !r.hovers.is_empty()),
        )
        .await;
        let first = hover
            .as_ref()
            .ok()
            .and_then(|h| h.hovers.first())
            .map(|h| h.contents.value.clone());
        checks.add(
            "hover",
            first.as_deref().is_some_and(|h| h.contains("```rust")),
            format!(
                "{}: {:?}",
                spot.what,
                first.map(|f| f.chars().take(240).collect::<String>().replace('\n', "⏎"))
            ),
        );
        let references = client
            .request::<lspm::References>(ReferencesParams {
                workspace: wid.clone(),
                root,
                path: file.clone(),
                at: spot.at,
                rev: None,
                include_declaration: true,
            })
            .await;
        checks.add(
            "references",
            references.as_ref().is_ok_and(|r| r.locations.len() >= 2),
            format!("{}: {}", spot.what, listed(&references)),
        );
    }
    // Implementation: of the project's traits, the first one implemented
    // somewhere else than its declaration.
    let mut implementation = None;
    for (path, name, p) in rust_traits(&project).into_iter().take(40) {
        let Ok(r) = client
            .request::<lspm::Implementation>(AtParams {
                workspace: wid.clone(),
                root,
                path: path.clone(),
                at: p,
                rev: None,
            })
            .await
        else {
            continue;
        };
        let elsewhere = r.locations.iter().find(|l| match &l.target {
            lspm::Target::Workspace { path: there, .. } => {
                *there != path || l.range.start.line != p.line
            }
            _ => false,
        });
        if let Some(l) = elsewhere {
            implementation = Some(format!(
                "trait {name} ({path}) → {}:{} ({} found)",
                describe(l),
                l.range.start.line + 1,
                r.locations.len()
            ));
            break;
        }
    }
    checks.add(
        "implementation",
        implementation.is_some(),
        implementation.unwrap_or_else(|| "no trait with an implementation".into()),
    );

    // 5. Completion and signature help.
    if let Some(spot) = sites.calls.first() {
        let c = client
            .request::<lspm::Completion>(lspm::CompletionParams {
                workspace: wid.clone(),
                root,
                path: file.clone(),
                at: spot.at,
                rev: None,
                trigger: Some(".".into()),
            })
            .await;
        checks.add(
            "completion",
            c.as_ref().is_ok_and(|c| !c.items.is_empty()),
            format!(
                "after the dot of {}: {:?}",
                spot.what,
                c.as_ref().map(|c| (
                    c.items.len(),
                    c.items
                        .iter()
                        .take(4)
                        .map(|i| i.label.clone())
                        .collect::<Vec<_>>()
                ))
            ),
        );
    }
    let mut help = None;
    for spot in sites.arguments.iter().take(10) {
        if let Ok(r) = client
            .request::<lspm::SignatureHelpInfo>(at(spot.at, None))
            .await
            && let Some(h) = r.help
        {
            help = Some(format!(
                "{}: {:?}",
                spot.what,
                h.signatures
                    .iter()
                    .map(|s| s.label.clone())
                    .collect::<Vec<_>>()
            ));
            break;
        }
    }
    checks.add(
        "signature help",
        help.is_some(),
        help.unwrap_or_else(|| "none".into()),
    );

    // 6. Diagnostics, on unsaved text, and clearing after the fix.
    let Some((body, indent)) = sites.body.clone() else {
        panic!("{file} has no function body to break");
    };
    let broken = format!("\n{indent}let coqo_broken: i32 = \"no\";");
    let mut rev = opened.rev;
    let mut seq = 0;
    let mut edit = async |edits: Vec<bufm::TextEdit>, rev: &mut u64| {
        seq += 1;
        client
            .notify::<bufm::Edit>(bufm::EditParams {
                buffer: opened.buffer,
                replica: opened.replica.clone(),
                base_rev: *rev,
                client_seq: seq,
                edits,
            })
            .await
            .unwrap();
        *rev += 1;
        let ack = tokio::time::timeout(Duration::from_secs(10), watching.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(ack.event.rev, *rev);
    };
    let body_line = text[..body].matches('\n').count() as u32;
    let is_ours = |d: &lspm::Diagnostic| {
        d.severity == Some(lspm::Severity::Error) && d.range.start.line == body_line + 1
    };
    let errors = |r: &lspm::DiagnosticsResult| {
        r.diagnostics
            .iter()
            .filter(|d| d.severity == Some(lspm::Severity::Error))
            .map(|d| format!("{}: {}", d.range.start.line + 1, d.message))
            .collect::<Vec<_>>()
    };
    let baseline = client.request::<lspm::Diagnostics>(doc(None)).await;
    eprintln!(
        "errors before the edit: {:?}",
        baseline.as_ref().map(errors)
    );
    edit(vec![bufm::TextEdit::insert(body, broken.clone())], &mut rev).await;
    let t = Instant::now();
    let shown = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        |r| r.as_ref().is_ok_and(|r| r.diagnostics.iter().any(is_ours)),
    )
    .await;
    checks.add(
        "diagnostics appear",
        shown
            .as_ref()
            .is_ok_and(|r| r.diagnostics.iter().any(is_ours)),
        format!(
            "after {:.1}s: {:?}",
            t.elapsed().as_secs_f64(),
            shown.as_ref().map(errors)
        ),
    );
    edit(
        vec![bufm::TextEdit::new(body..body + broken.len(), "")],
        &mut rev,
    )
    .await;
    let t = Instant::now();
    let cleared = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        |r| r.as_ref().is_ok_and(|r| !r.diagnostics.iter().any(is_ours)),
    )
    .await;
    checks.add(
        "diagnostics clear",
        cleared
            .as_ref()
            .is_ok_and(|r| !r.diagnostics.iter().any(is_ours)),
        format!(
            "after {:.1}s: {:?}",
            t.elapsed().as_secs_f64(),
            cleared.as_ref().map(errors)
        ),
    );

    // 7. Format (rustfmt, through rust-analyzer): an over-indented
    // statement comes back.
    let extra = "      ";
    let first_stmt = body + 1 + indent.len();
    edit(vec![bufm::TextEdit::insert(first_stmt, extra)], &mut rev).await;
    let formatted = client
        .request::<lspm::Format>(lspm::FormatParams {
            workspace: wid.clone(),
            root,
            path: file.clone(),
            range: None,
            rev: Some(rev),
            tab_size: 4,
            insert_spaces: true,
            file_indent: false,
            apply: false,
        })
        .await;
    checks.add(
        "format",
        formatted
            .as_ref()
            .is_ok_and(|f| !f.edits.is_empty() && f.server.as_deref() == Some("rust-analyzer")),
        format!(
            "{:?}",
            formatted.as_ref().map(|f| (
                f.server.clone(),
                f.edits.len(),
                f.edits
                    .iter()
                    .take(3)
                    .map(|e| (e.range.start, e.text.clone()))
                    .collect::<Vec<_>>(),
                f.problems.clone()
            ))
        ),
    );
    edit(
        vec![bufm::TextEdit::new(
            first_stmt..first_stmt + extra.len(),
            "",
        )],
        &mut rev,
    )
    .await;

    // 8. A crash, with unsaved text: it comes back, and has the text.
    edit(vec![bufm::TextEdit::insert(body, broken.clone())], &mut rev).await;
    let _ = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        |r| r.as_ref().is_ok_and(|r| r.diagnostics.iter().any(is_ours)),
    )
    .await;
    let before = ra_info().await.instances[0].clone();
    let pid = before.pid.expect("rust-analyzer's pid");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    // It leaves Ready, then settles again.
    let t = Instant::now();
    let mut left = None;
    while t.elapsed() < Duration::from_secs(30) {
        let r = row(&client, &wid, "rs").await;
        if r.state != LanguageState::Ready {
            left = Some((r.state, r.message));
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (back, took, _) = settle_noting(&client, &wid, "rs", budget).await;
    let after = ra_info().await.instances[0].clone();
    // The unsaved line moved the code below it one line down: a definition
    // one line lower answers only if the server has the unsaved text.
    let mut same = None;
    let mut errors_back = None;
    if back.state == LanguageState::Ready {
        errors_back = Some(
            ask_until(
                ask,
                || client.request::<lspm::Diagnostics>(doc(Some(rev))),
                |r| r.as_ref().is_ok_and(|r| r.diagnostics.iter().any(is_ours)),
            )
            .await
            .is_ok_and(|r| r.diagnostics.iter().any(is_ours)),
        );
        if let Some((spot, l)) = &project_site {
            let mut p = spot.at;
            if p.line > body_line {
                p.line += 1;
            }
            let r = ask_until(
                ask,
                || client.request::<lspm::Definition>(at(p, Some(rev))),
                |r| r.as_ref().is_ok_and(|r| !r.locations.is_empty()),
            )
            .await;
            same = Some(r.as_ref().is_ok_and(|r| {
                r.locations
                    .iter()
                    .any(|x| x.target == l.target && x.range == l.range)
            }));
        }
    }
    checks.add(
        "crash recovery",
        left.is_some()
            && back.state == LanguageState::Ready
            && after.pid != Some(pid)
            && errors_back == Some(true)
            && same != Some(false),
        format!(
            "left Ready as {left:?}; {:?} again after {:.1}s (message {:?}, pid {pid} → {:?}, restarts {}); \
             the unsaved error shown again: {errors_back:?}; definition below the unsaved line: {same:?}",
            back.state,
            took.as_secs_f64(),
            back.message,
            after.pid,
            after.restarts
        ),
    );
    edit(
        vec![bufm::TextEdit::new(body..body + broken.len(), "")],
        &mut rev,
    )
    .await;

    println!(
        "CHECKLIST rust-analyzer ({:?}) on {} ({file})",
        info.command,
        source.display()
    );
    for (item, pass, detail) in &checks.0 {
        println!(
            "CHECK {item}: {} — {detail}",
            if *pass { "pass" } else { "FAIL" }
        );
    }
    drop(daemon);
    let failed: Vec<&str> = checks
        .0
        .iter()
        .filter(|l| !l.1)
        .map(|l| l.0.as_str())
        .collect();
    assert!(failed.is_empty(), "failed: {failed:?}");
}

/// The checklist's ways for Rust to fail (#623), each of which must end
/// visibly, saying what to do: no Rust toolchain at all, a toolchain
/// without `rust-src` that rustup doesn't manage (a distro's Rust), and a
/// broken `Cargo.toml`. On `fixtures/rust-workspace`, with Coqo's install of
/// rust-analyzer (it needs `PATH` and Cargo's home without one).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn checklist_rust_analyzer_failures() {
    use std::ffi::OsString;
    use std::os::unix::fs::{PermissionsExt, symlink};
    if !enabled() {
        return;
    }
    let budget = Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    );
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    let real_sysroot = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
        .expect("the machine's own Rust, to fake a distro's");
    let mut checks = Checks::default();
    // Each case: the project's change, the environment, what the row must
    // say, and a definition into std that must say why it found nothing.
    let cases: [(&str, &str, &[&str]); 3] = [
        ("no Rust toolchain", "", &["rustup.rs"]),
        ("a Rust without rust-src or rustup", "", &["rust-src"]),
        ("a broken Cargo.toml", "members = [", &["Cargo.toml"]),
    ];
    for (what, cargo_toml, says) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        copy_tree(&repo().join("fixtures/rust-workspace"), &project);
        if !cargo_toml.is_empty() {
            let manifest = project.join("Cargo.toml");
            let text = std::fs::read_to_string(&manifest).unwrap();
            std::fs::write(
                &manifest,
                text.replacen("members = [\"crates/*\"]", cargo_toml, 1),
            )
            .unwrap();
        }
        // No `~/.cargo/bin`: an empty Cargo home, and a PATH without it.
        let cargo_home = tmp.path().join("cargo-home");
        std::fs::create_dir_all(&cargo_home).unwrap();
        let mut path = OsString::from("/usr/bin:/bin");
        if what.contains("without rust-src") {
            // A sysroot like a distro's: the toolchain, without rust-src.
            let sysroot = tmp.path().join("distro-rust");
            std::fs::create_dir_all(sysroot.join("lib")).unwrap();
            for d in ["libexec", "lib/rustlib/x86_64-unknown-linux-gnu"] {
                let from = real_sysroot.join(d);
                if from.exists() {
                    std::fs::create_dir_all(sysroot.join(d).parent().unwrap()).unwrap();
                    symlink(&from, sysroot.join(d)).unwrap();
                }
            }
            let bin = sysroot.join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            symlink(real_sysroot.join("bin/cargo"), bin.join("cargo")).unwrap();
            let rustc = bin.join("rustc");
            std::fs::write(
                &rustc,
                format!(
                    "#!/bin/sh\nif [ \"$*\" = \"--print sysroot\" ]; then echo '{}'; exit 0; fi\nexec '{}' \"$@\"\n",
                    sysroot.display(),
                    real_sysroot.join("bin/rustc").display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&rustc, std::fs::Permissions::from_mode(0o755)).unwrap();
            path = OsString::from(format!("{}:/usr/bin:/bin", bin.display()));
        } else if !what.contains("no Rust") {
            // The machine's own Rust.
            path = OsString::from(format!(
                "{}:/usr/bin:/bin",
                real_sysroot.join("bin").display()
            ));
        }
        eprintln!("{what}");
        let (daemon, client) = daemon_env(
            tmp.path(),
            &data,
            "",
            "checklist-rust-analyzer-failure",
            &[
                ("PATH", path),
                ("CARGO_HOME", cargo_home.into_os_string()),
                // What `cargo test` and rustup's proxy set for this test.
                ("CARGO", OsString::new()),
                ("RUSTC", OsString::new()),
                ("RUSTUP_TOOLCHAIN", OsString::new()),
            ],
        )
        .await;
        let ws = client
            .request::<wsm::Open>(OpenParams {
                path: Some(project.display().to_string()),
                ..OpenParams::default()
            })
            .await
            .unwrap();
        let lang = row(&client, &ws.id, "rs").await;
        client
            .request::<ism::Set>(ism::SetParams {
                workspace: ws.id.clone(),
                language: lang.id.clone(),
                on: true,
            })
            .await
            .unwrap();
        let (settled, took, seen) = settle_noting(&client, &ws.id, "rs", budget).await;
        // A notice may follow Ready: give the server a moment to report.
        let later = ask_until(
            Duration::from_secs(60),
            || async { Ok::<_, ()>(row(&client, &ws.id, "rs").await) },
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.message
                        .as_deref()
                        .is_some_and(|m| says.iter().all(|s| m.contains(s)))
                })
            },
        )
        .await
        .unwrap();
        // What a click on std gets.
        let std_def = client
            .request::<lspm::Definition>(AtParams {
                workspace: ws.id.clone(),
                root: ws.roots[0].id,
                path: "crates/app/src/main.rs".into(),
                at: Pos::new(4, 23),
                rev: None,
            })
            .await;
        drop(daemon);
        checks.add(
            &format!("{what} is shown"),
            settled.state != LanguageState::Indexing
                && later
                    .message
                    .as_deref()
                    .is_some_and(|m| says.iter().all(|s| m.contains(s))),
            format!(
                "{:?} after {:.1}s ({seen:?}); the row says {:?}; definition of HashMap: {}",
                settled.state,
                took.as_secs_f64(),
                later.message,
                listed(&std_def)
            ),
        );
    }
    for (item, pass, detail) in &checks.0 {
        println!(
            "CHECK {item}: {} — {detail}",
            if *pass { "pass" } else { "FAIL" }
        );
    }
    let failed: Vec<&str> = checks
        .0
        .iter()
        .filter(|l| !l.1)
        .map(|l| l.0.as_str())
        .collect();
    assert!(failed.is_empty(), "failed: {failed:?}");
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
        "[intellisense]\njava.server = \"jdtls\"\nkotlin.server = \"kotlin-lsp\"\n",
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

// ---- The real-server checklist of a language issue (#621) ----------------

/// A place in the checked file, found with tree-sitter.
#[derive(Clone, Debug)]
struct Spot {
    /// What it is, for the printout (`call total`, `type List`).
    what: String,
    at: Pos,
}

/// The sites of one Java file the checklist asks about: method calls on a
/// receiver (at the name, just after the dot), the inside of their
/// argument lists, types in use, imported names, and where the first
/// method's body starts.
struct JavaSites {
    calls: Vec<Spot>,
    arguments: Vec<Spot>,
    types: Vec<Spot>,
    imports: Vec<Spot>,
    /// Byte offset just after the first method body's `{`, and the
    /// indentation of its first statement.
    body: Option<(usize, String)>,
}

fn java_sites(text: &str) -> JavaSites {
    let lang = coqo_syntax::Language::for_path("A.java").unwrap();
    let doc = coqo_syntax::Document::new(lang, text.to_owned());
    let pos = |p: coqo_syntax::tree_sitter::Point| Pos::new(p.row as u32, p.column as u32);
    let mut out = JavaSites {
        calls: Vec::new(),
        arguments: Vec::new(),
        types: Vec::new(),
        imports: Vec::new(),
        body: None,
    };
    let mut stack = vec![doc.tree().root_node()];
    let mut nodes = Vec::new();
    while let Some(n) = stack.pop() {
        nodes.push(n);
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
    }
    nodes.sort_by_key(|n| n.start_byte());
    for n in nodes {
        let name = &text[n.byte_range()];
        match n.kind() {
            "method_invocation" if n.child_by_field_name("object").is_some() => {
                let Some(m) = n.child_by_field_name("name") else {
                    continue;
                };
                out.calls.push(Spot {
                    what: format!("call {}", &text[m.byte_range()]),
                    at: pos(m.start_position()),
                });
                if let Some(args) = n.child_by_field_name("arguments")
                    && args.named_child_count() > 0
                {
                    let mut p = args.start_position();
                    p.column += 1;
                    out.arguments.push(Spot {
                        what: format!("arguments of {}", &text[m.byte_range()]),
                        at: pos(p),
                    });
                }
            }
            "type_identifier" => {
                let mut up = n.parent();
                let mut in_import = false;
                while let Some(u) = up {
                    in_import |= u.kind() == "import_declaration";
                    up = u.parent();
                }
                if !in_import {
                    out.types.push(Spot {
                        what: format!("type {name}"),
                        at: pos(n.start_position()),
                    });
                }
            }
            "import_declaration" => {
                // `import a.b.C;`: at `C`.
                let mut c = n.walk();
                let Some(path) = n
                    .named_children(&mut c)
                    .find(|c| c.kind() == "scoped_identifier")
                else {
                    continue;
                };
                if let Some(last) = path.child_by_field_name("name") {
                    out.imports.push(Spot {
                        what: format!("import {}", &text[path.byte_range()]),
                        at: pos(last.start_position()),
                    });
                }
            }
            "method_declaration" if out.body.is_none() => {
                let Some(body) = n.child_by_field_name("body") else {
                    continue;
                };
                let mut c = body.walk();
                let Some(first) = body.named_children(&mut c).next() else {
                    continue;
                };
                let line_start = text[..first.start_byte()].rfind('\n').map_or(0, |i| i + 1);
                let indent = text[line_start..first.start_byte()].to_owned();
                if indent.trim().is_empty() && line_start > body.start_byte() {
                    out.body = Some((body.start_byte() + 1, indent));
                }
            }
            _ => {}
        }
    }
    out
}

/// The Java interfaces, then classes, declared under `root`: their file,
/// name, and the name's position.
fn java_interfaces(root: &Path) -> Vec<(String, String, Pos)> {
    let mut files = Vec::new();
    jvm_files(root, &mut files);
    let lang = coqo_syntax::Language::for_path("A.java").unwrap();
    let mut out = Vec::new();
    for f in files
        .iter()
        .filter(|f| f.extension().is_some_and(|e| e == "java"))
    {
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        let doc = coqo_syntax::Document::new(lang, text.clone());
        let mut stack = vec![doc.tree().root_node()];
        while let Some(n) = stack.pop() {
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
            let kind = n.kind();
            if matches!(kind, "interface_declaration" | "class_declaration")
                && let Some(name) = n.child_by_field_name("name")
            {
                let p = name.start_position();
                out.push((
                    kind != "interface_declaration",
                    f.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    text[name.byte_range()].to_owned(),
                    Pos::new(p.row as u32, p.column as u32),
                ));
            }
        }
    }
    // Interfaces first, then classes (a class's implementations are its
    // subclasses).
    out.sort_by_key(|t| t.0);
    out.into_iter().map(|(_, f, n, p)| (f, n, p)).collect()
}

/// Where a location points: the project, the JDK, a library, a file.
fn target_kind(l: &lspm::Location) -> &'static str {
    match &l.target {
        lspm::Target::Workspace { .. } => "project",
        lspm::Target::External { .. } => "external file",
        lspm::Target::Virtual { binary_name, .. }
            if binary_name
                .as_deref()
                .is_some_and(|b| b.starts_with("java.") || b.starts_with("javax.")) =>
        {
            "JDK"
        }
        lspm::Target::Virtual { .. } => "library",
    }
}

fn describe(l: &lspm::Location) -> String {
    match &l.target {
        lspm::Target::Workspace { path, .. } => format!("{path}:{}", l.range.start.line + 1),
        lspm::Target::External { path } => path.clone(),
        lspm::Target::Virtual {
            name,
            binary_name,
            archive,
            ..
        } => format!(
            "{} ({name}) in {}",
            binary_name.as_deref().unwrap_or("?"),
            archive.as_deref().unwrap_or("?")
        ),
    }
}

/// The first places of a navigation answer, or its error.
fn listed<E: std::fmt::Debug>(r: &Result<NavResult, E>) -> String {
    match r {
        Ok(r) if r.problems.is_empty() => format!(
            "{:?}",
            r.locations.iter().take(5).map(describe).collect::<Vec<_>>()
        ),
        Ok(r) => format!(
            "{:?}, problems {:?}",
            r.locations.iter().take(5).map(describe).collect::<Vec<_>>(),
            r.problems
                .iter()
                .map(|p| p.message.as_str())
                .collect::<Vec<_>>()
        ),
        Err(e) => format!("error {e:?}"),
    }
}

/// The checklist's lines: item, passed, what was seen.
#[derive(Default)]
struct Checks(Vec<(String, bool, String)>);

impl Checks {
    fn add(&mut self, item: &str, pass: bool, detail: impl Into<String>) {
        let detail = detail.into();
        eprintln!(
            "CHECK {item}: {} — {detail}",
            if pass { "pass" } else { "FAIL" }
        );
        self.0.push((item.to_owned(), pass, detail));
    }
}

/// Start `coqod` on `data`, with `settings` as the user's settings, and
/// connect. Its log is `<data>/<log>.log`.
async fn daemon_on(tmp: &Path, data: &Path, settings: &str, log: &str) -> (Daemon, Client) {
    daemon_env(tmp, data, settings, log, &[]).await
}

/// [`daemon_on`], with more environment variables for `coqod` (a `PATH`
/// without a runtime); an empty value removes the variable (`CARGO`, which
/// `cargo test` sets).
async fn daemon_env(
    tmp: &Path,
    data: &Path,
    settings: &str,
    log: &str,
    env: &[(&str, std::ffi::OsString)],
) -> (Daemon, Client) {
    let (run, config) = (tmp.join("run"), tmp.join("config"));
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("settings.toml"), settings).unwrap();
    std::fs::create_dir_all(data).unwrap();
    let log = std::fs::File::create(data.join(format!("{log}.log"))).unwrap();
    let mut command = Command::new(COQOD);
    command
        .args(["--foreground", "--always-on"])
        .env(RUNTIME_DIR_ENV, &run)
        .env(DATA_DIR_ENV, data)
        .env(CONFIG_DIR_ENV, &config)
        .env("COQO_LOG", "info")
        .env(coqo_kernel::shell_env::SHELL_ENV_VAR, "0");
    for (k, v) in env {
        if v.is_empty() {
            command.env_remove(k);
        } else {
            command.env(k, v);
        }
    }
    let daemon = Daemon(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let paths = DaemonPaths::at(&run);
    let started = Instant::now();
    let client = loop {
        match connect(&paths, ClientConfig::new("coqod-checklist", "test")).await {
            Ok((c, _)) => break c,
            Err(e) => {
                assert!(started.elapsed() < Duration::from_secs(20), "coqod: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    (daemon, client)
}

/// Follow the row of `.ext` until it settles (`Ready`, `Failed`, or
/// `Missing` saying why) or `budget` passes, printing every state it passes
/// through. The last row, and how long it took.
async fn settle(
    client: &Client,
    ws: &WorkspaceId,
    ext: &str,
    budget: Duration,
) -> (LanguageInfo, Duration) {
    let t0 = Instant::now();
    let mut last = None;
    loop {
        let lang = row(client, ws, ext).await;
        let word = (
            lang.state,
            lang.message.clone(),
            lang.progress.as_ref().map(|p| p.title.clone()),
        );
        if last.as_ref() != Some(&word) {
            eprintln!(
                "[{:6.1}s] {} {:?} {:?} progress {:?}",
                t0.elapsed().as_secs_f64(),
                lang.server,
                word.0,
                word.1,
                word.2
            );
            last = Some(word);
        }
        let settled = match lang.state {
            LanguageState::Ready | LanguageState::Failed => true,
            LanguageState::Missing => lang.install.is_none() || lang.message.is_some(),
            _ => false,
        };
        if settled || t0.elapsed() >= budget {
            return (lang, t0.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Ask until `ok` holds or `budget` passes: the last answer. A server
/// answers some requests only once it has built what they need.
async fn ask_until<T, E, F>(
    budget: Duration,
    mut ask: impl FnMut() -> F,
    ok: impl Fn(&Result<T, E>) -> bool,
) -> Result<T, E>
where
    F: std::future::Future<Output = Result<T, E>>,
{
    let t0 = Instant::now();
    loop {
        let r = ask().await;
        if ok(&r) || t0.elapsed() >= budget {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// The real-server checklist of #621 for JDT LS, through a real `coqod`,
/// as the UI asks: the bolt installs and starts the server under
/// *Automatic*, then outline, workspace symbols, definition (project,
/// library, JDK), hover, references, implementation, completion, signature
/// help, diagnostics on unsaved text, format, and a crash with unsaved
/// text. It prints a `CHECK` line per item and fails naming the ones that
/// failed.
///
/// - `COQO_CHECKLIST_PROJECT`: a Maven or Gradle project to copy and check
///   (default: `fixtures/checkout-service`).
/// - `COQO_CHECKLIST_FILE`: the Java file in it to check (default: the
///   fixture's `CheckoutService.java`).
/// - `COQO_CHECKLIST_SETTINGS`: more of the user's `settings.toml`, such as
///   `[lsp.jdtls]` options.
/// - `COQO_SMOKE_DATA_DIR`, `COQO_SMOKE_BUDGET`: as for the smoke tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn checklist_jdtls() {
    use coqo_protocol::methods::buffer as bufm;
    use futures_util::StreamExt as _;
    if !enabled() {
        return;
    }
    let budget = Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    );
    let ask = Duration::from_secs(60);
    let source = std::env::var_os("COQO_CHECKLIST_PROJECT")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo().join("fixtures/checkout-service"));
    let file = std::env::var("COQO_CHECKLIST_FILE").unwrap_or_else(|_| {
        "checkout-app/src/main/java/com/acme/checkout/CheckoutService.java".into()
    });
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    copy_tree(&source, &project);
    let settings = format!(
        "[intellisense]\njava.server = \"automatic\"\n{}\n",
        std::env::var("COQO_CHECKLIST_SETTINGS").unwrap_or_default()
    );
    let (daemon, client) = daemon_on(tmp.path(), &data, &settings, "checklist-jdtls").await;
    let mut checks = Checks::default();
    let ws = client
        .request::<wsm::Open>(OpenParams {
            path: Some(project.display().to_string()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    let root = ws.roots[0].id;
    let wid = ws.id.clone();
    let jdtls_info = async || {
        client
            .request::<lspm::Servers>(lspm::ServersParams {
                workspace: wid.clone(),
            })
            .await
            .unwrap()
            .servers
            .into_iter()
            .find(|s| s.id == "jdtls")
            .expect("JDT LS is registered")
    };

    // 1. The bolt installs the server (or finds it), and startup ends.
    let before = row(&client, &wid, "java").await;
    client
        .request::<ism::Set>(ism::SetParams {
            workspace: wid.clone(),
            language: before.id.clone(),
            on: true,
        })
        .await
        .unwrap();
    let (ready, took) = settle(&client, &wid, "java", budget).await;
    let info = jdtls_info().await;
    checks.add(
        "install",
        ready.server == "jdtls" && ready.state != LanguageState::Missing,
        format!(
            "Automatic runs {}; before: {:?}, install {:?}; command {:?}",
            ready.server, before.state, before.install, info.command
        ),
    );
    checks.add(
        "startup ends",
        ready.state == LanguageState::Ready && ready.message.is_none(),
        format!(
            "{:?} after {:.1}s, message {:?}",
            ready.state,
            took.as_secs_f64(),
            ready.message
        ),
    );
    assert_eq!(
        ready.state,
        LanguageState::Ready,
        "JDT LS never got ready: {ready:?}"
    );

    // The file, open as the UI opens it.
    let opened = client
        .request::<bufm::Open>(bufm::OpenParams {
            workspace: wid.clone(),
            root,
            path: file.clone(),
            replica: None,
        })
        .await
        .unwrap();
    let mut watching = client
        .subscribe::<bufm::Changes>(
            bufm::ChangesParams {
                buffer: opened.buffer,
            },
            None,
        )
        .await
        .unwrap();
    let text = opened.text.clone();
    let sites = java_sites(&text);
    let at = |p: Pos, rev: Option<u64>| AtParams {
        workspace: wid.clone(),
        root,
        path: file.clone(),
        at: p,
        rev,
    };
    let doc = |rev: Option<u64>| lspm::DocParams {
        workspace: wid.clone(),
        root,
        path: file.clone(),
        rev,
    };

    // 2. Outline and workspace symbols.
    let outline = ask_until(
        ask,
        || client.request::<lspm::DocumentSymbols>(doc(None)),
        |r| r.as_ref().is_ok_and(|r| !r.symbols.is_empty()),
    )
    .await;
    let class = outline
        .as_ref()
        .ok()
        .and_then(|o| {
            o.symbols.iter().find(|s| {
                matches!(
                    s.kind,
                    lspm::SymbolKind::Class | lspm::SymbolKind::Interface | lspm::SymbolKind::Enum
                )
            })
        })
        .map(|s| (s.name.clone(), s.children.len()));
    checks.add(
        "outline",
        class.as_ref().is_some_and(|c| c.1 > 0),
        format!(
            "(type, members) {:?} from {:?}",
            class,
            outline.as_ref().map(|o| o.server.clone())
        ),
    );
    if let Some((name, _)) = &class {
        let found = ask_until(
            ask,
            || {
                client.request::<lspm::WorkspaceSymbols>(lspm::WorkspaceSymbolsParams {
                    workspace: wid.clone(),
                    query: name.clone(),
                    limit: Some(50),
                })
            },
            |r| {
                r.as_ref()
                    .is_ok_and(|r| r.symbols.iter().any(|s| &s.name == name))
            },
        )
        .await;
        let hit = found
            .as_ref()
            .ok()
            .and_then(|r| r.symbols.iter().find(|s| &s.name == name));
        checks.add(
            "workspace symbols",
            hit.is_some_and(
                |s| matches!(&s.target, lspm::Target::Workspace { path, .. } if *path == file),
            ),
            format!(
                "{name}: {:?}",
                found.as_ref().map(|r| r
                    .symbols
                    .iter()
                    .take(3)
                    .map(|s| (s.name.clone(), s.target.clone()))
                    .collect::<Vec<_>>())
            ),
        );
    }

    // 3. Definition: into the project, a library jar, the JDK.
    let mut project_site: Option<(Spot, lspm::Location)> = None;
    let mut library: Option<(Spot, lspm::Location)> = None;
    let mut jdk: Option<(Spot, lspm::Location)> = None;
    let candidates: Vec<Spot> = sites
        .calls
        .iter()
        .chain(&sites.imports)
        .chain(&sites.types)
        .cloned()
        .collect();
    for spot in candidates.iter().take(120) {
        if project_site.is_some() && library.is_some() && jdk.is_some() {
            break;
        }
        let Ok(r) = client.request::<lspm::Definition>(at(spot.at, None)).await else {
            continue;
        };
        let Some(l) = r.locations.first() else {
            continue;
        };
        let slot = match target_kind(l) {
            "project" => &mut project_site,
            "JDK" => &mut jdk,
            "library" => &mut library,
            _ => continue,
        };
        if slot.is_none() {
            *slot = Some((spot.clone(), l.clone()));
        }
    }
    let show = |s: &Option<(Spot, lspm::Location)>| {
        s.as_ref().map_or_else(
            || "no site found".to_owned(),
            |(spot, l)| {
                format!(
                    "{} at {}:{} → {}",
                    spot.what,
                    spot.at.line + 1,
                    spot.at.col + 1,
                    describe(l)
                )
            },
        )
    };
    checks.add(
        "definition in the project",
        project_site.is_some(),
        show(&project_site),
    );
    for (item, s) in [
        ("definition into a library", &library),
        ("definition into the JDK", &jdk),
    ] {
        let Some((_, l)) = s else {
            checks.add(item, false, "no site found");
            continue;
        };
        let shown = client
            .request::<lspm::VirtualDocument>(lspm::VirtualDocumentParams {
                workspace: wid.clone(),
                uri: l.uri.clone(),
                server: l.server.clone(),
            })
            .await;
        let detail = match &shown {
            Ok(t) => format!(
                "{}; {} lines: {:?}",
                show(s),
                t.text.lines().count(),
                t.text.lines().take(3).collect::<Vec<_>>()
            ),
            Err(e) => format!("{}; virtualDocument failed: {e:?}", show(s)),
        };
        checks.add(
            item,
            shown.as_ref().is_ok_and(|t| !t.text.is_empty()),
            detail,
        );
    }

    // 4. Hover, references and implementation.
    if let Some((spot, _)) = &project_site {
        let hover = ask_until(
            ask,
            || client.request::<lspm::HoverInfo>(at(spot.at, None)),
            |r| r.as_ref().is_ok_and(|r| !r.hovers.is_empty()),
        )
        .await;
        let first = hover.as_ref().ok().and_then(|h| h.hovers.first()).map(|h| {
            h.contents
                .value
                .chars()
                .take(200)
                .collect::<String>()
                .replace('\n', "⏎")
        });
        checks.add(
            "hover",
            first.is_some(),
            format!("{}: {first:?}", spot.what),
        );
        let references = || {
            client.request::<lspm::References>(ReferencesParams {
                workspace: wid.clone(),
                root,
                path: file.clone(),
                at: spot.at,
                rev: None,
                include_declaration: true,
            })
        };
        let enough = |r: &Result<NavResult, _>| r.as_ref().is_ok_and(|r| r.locations.len() >= 2);
        // The first answer is what the user gets; a later one says whether
        // the server was still indexing.
        let first = references().await;
        let t = Instant::now();
        let later = if enough(&first) {
            None
        } else {
            Some(ask_until(Duration::from_secs(60), references, enough).await)
        };
        // Without any: what the file's other names get, to tell one name
        // from all of them.
        let mut others = Vec::new();
        if !enough(&first) {
            for other in sites.calls.iter().chain(&sites.types).take(8) {
                let r = client
                    .request::<lspm::References>(ReferencesParams {
                        workspace: wid.clone(),
                        root,
                        path: file.clone(),
                        at: other.at,
                        rev: None,
                        include_declaration: true,
                    })
                    .await;
                others.push(format!(
                    "{} {}",
                    other.what,
                    r.map_or_else(
                        |e| format!("{e:?}"),
                        |r| format!(
                            "{} {:?}",
                            r.locations.len(),
                            r.problems.iter().map(|p| &p.message).collect::<Vec<_>>()
                        )
                    )
                ));
            }
        }
        checks.add(
            "references",
            enough(&first),
            format!(
                "{}: {}{}{}",
                spot.what,
                listed(&first),
                later.map_or(String::new(), |l| format!(
                    "; asked again for {:.1}s: {}",
                    t.elapsed().as_secs_f64(),
                    listed(&l)
                )),
                if others.is_empty() {
                    String::new()
                } else {
                    format!("; others: {}", others.join(", "))
                }
            ),
        );
    }
    // Implementation: of the project's Java interfaces (then classes), the
    // first one with an implementation (a subclass) in another file.
    let mut implementation = None;
    for (path, name, p) in java_interfaces(&project).into_iter().take(40) {
        let Ok(r) = client
            .request::<lspm::Implementation>(AtParams {
                workspace: wid.clone(),
                root,
                path: path.clone(),
                at: p,
                rev: None,
            })
            .await
        else {
            continue;
        };
        let other = r.locations.iter().find(
            |l| matches!(&l.target, lspm::Target::Workspace { path: there, .. } if *there != path),
        );
        if let Some(l) = other {
            implementation = Some(format!(
                "interface {name} ({path}) → {} ({} found)",
                describe(l),
                r.locations.len()
            ));
            break;
        }
    }
    checks.add(
        "implementation",
        implementation.is_some(),
        implementation.unwrap_or_else(|| "no site with an implementation elsewhere".into()),
    );

    // 5. Completion and signature help.
    if let Some(spot) = sites.calls.first() {
        let c = client
            .request::<lspm::Completion>(lspm::CompletionParams {
                workspace: wid.clone(),
                root,
                path: file.clone(),
                at: spot.at,
                rev: None,
                trigger: Some(".".into()),
            })
            .await;
        checks.add(
            "completion",
            c.as_ref().is_ok_and(|c| !c.items.is_empty()),
            format!(
                "after the dot of {}: {:?}",
                spot.what,
                c.as_ref().map(|c| (
                    c.items.len(),
                    c.items
                        .iter()
                        .take(4)
                        .map(|i| i.label.clone())
                        .collect::<Vec<_>>()
                ))
            ),
        );
    }
    let mut help = None;
    for spot in sites.arguments.iter().take(10) {
        if let Ok(r) = client
            .request::<lspm::SignatureHelpInfo>(at(spot.at, None))
            .await
            && let Some(h) = r.help
        {
            help = Some(format!(
                "{}: {:?}",
                spot.what,
                h.signatures
                    .iter()
                    .map(|s| s.label.clone())
                    .collect::<Vec<_>>()
            ));
            break;
        }
    }
    checks.add(
        "signature help",
        help.is_some(),
        help.unwrap_or_else(|| "none".into()),
    );

    // 6. Diagnostics, on unsaved text, and clearing after the fix.
    let Some((body, indent)) = sites.body.clone() else {
        panic!("{file} has no method body to break");
    };
    let broken = format!("\n{indent}int coqoBroken = \"no\";");
    let mut rev = opened.rev;
    let mut seq = 0;
    let mut edit = async |edits: Vec<bufm::TextEdit>, rev: &mut u64| {
        seq += 1;
        client
            .notify::<bufm::Edit>(bufm::EditParams {
                buffer: opened.buffer,
                replica: opened.replica.clone(),
                base_rev: *rev,
                client_seq: seq,
                edits,
            })
            .await
            .unwrap();
        *rev += 1;
        let ack = tokio::time::timeout(Duration::from_secs(10), watching.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(ack.event.rev, *rev);
    };
    let is_ours = |d: &lspm::Diagnostic| {
        d.severity == Some(lspm::Severity::Error)
            && d.message.contains("String")
            && d.message.contains("int")
    };
    let errors = |r: &lspm::DiagnosticsResult| {
        r.diagnostics
            .iter()
            .filter(|d| d.severity == Some(lspm::Severity::Error))
            .map(|d| format!("{}: {}", d.range.start.line + 1, d.message))
            .collect::<Vec<_>>()
    };
    let baseline = client.request::<lspm::Diagnostics>(doc(None)).await;
    eprintln!(
        "errors before the edit: {:?}",
        baseline.as_ref().map(errors)
    );
    edit(vec![bufm::TextEdit::insert(body, broken.clone())], &mut rev).await;
    let t = Instant::now();
    let shown = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        |r| r.as_ref().is_ok_and(|r| r.diagnostics.iter().any(is_ours)),
    )
    .await;
    checks.add(
        "diagnostics appear",
        shown
            .as_ref()
            .is_ok_and(|r| r.diagnostics.iter().any(is_ours)),
        format!(
            "after {:.1}s: {:?}",
            t.elapsed().as_secs_f64(),
            shown.as_ref().map(errors)
        ),
    );
    edit(
        vec![bufm::TextEdit::new(body..body + broken.len(), "")],
        &mut rev,
    )
    .await;
    let t = Instant::now();
    let cleared = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        |r| r.as_ref().is_ok_and(|r| !r.diagnostics.iter().any(is_ours)),
    )
    .await;
    checks.add(
        "diagnostics clear",
        cleared
            .as_ref()
            .is_ok_and(|r| !r.diagnostics.iter().any(is_ours)),
        format!(
            "after {:.1}s: {:?}",
            t.elapsed().as_secs_f64(),
            cleared.as_ref().map(errors)
        ),
    );

    // 7. Format: an over-indented statement comes back.
    let extra = "      ";
    let first_stmt = body + 1 + indent.len();
    edit(vec![bufm::TextEdit::insert(first_stmt, extra)], &mut rev).await;
    let formatted = client
        .request::<lspm::Format>(lspm::FormatParams {
            workspace: wid.clone(),
            root,
            path: file.clone(),
            range: None,
            rev: Some(rev),
            tab_size: 4,
            insert_spaces: true,
            file_indent: false,
            apply: false,
        })
        .await;
    checks.add(
        "format",
        formatted
            .as_ref()
            .is_ok_and(|f| !f.edits.is_empty() && f.server.as_deref() == Some("jdtls")),
        format!(
            "{:?}",
            formatted.as_ref().map(|f| (
                f.server.clone(),
                f.edits.len(),
                f.edits
                    .iter()
                    .take(3)
                    .map(|e| (e.range.start, e.text.clone()))
                    .collect::<Vec<_>>(),
                f.problems.clone()
            ))
        ),
    );
    edit(
        vec![bufm::TextEdit::new(
            first_stmt..first_stmt + extra.len(),
            "",
        )],
        &mut rev,
    )
    .await;

    // 8. A crash, with unsaved text: it comes back, and has the text.
    edit(vec![bufm::TextEdit::insert(body, broken.clone())], &mut rev).await;
    let _ = ask_until(
        ask,
        || client.request::<lspm::Diagnostics>(doc(Some(rev))),
        |r| r.as_ref().is_ok_and(|r| r.diagnostics.iter().any(is_ours)),
    )
    .await;
    let before = jdtls_info().await.instances[0].clone();
    let pid = before.pid.expect("JDT LS's pid");
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    // It leaves Ready, then settles again.
    let t = Instant::now();
    let mut left = None;
    while t.elapsed() < Duration::from_secs(30) {
        let r = row(&client, &wid, "java").await;
        if r.state != LanguageState::Ready {
            left = Some((r.state, r.message));
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (back, took) = settle(&client, &wid, "java", budget).await;
    let after = jdtls_info().await.instances[0].clone();
    // The unsaved line moved the code below it one line down: a definition
    // one line lower answers only if the server has the unsaved text.
    let body_line = text[..body].matches('\n').count() as u32;
    let mut same = None;
    let mut errors_back = None;
    if back.state == LanguageState::Ready {
        errors_back = Some(
            ask_until(
                ask,
                || client.request::<lspm::Diagnostics>(doc(Some(rev))),
                |r| r.as_ref().is_ok_and(|r| r.diagnostics.iter().any(is_ours)),
            )
            .await
            .is_ok_and(|r| r.diagnostics.iter().any(is_ours)),
        );
        if let Some((spot, l)) = &project_site {
            let mut p = spot.at;
            if p.line > body_line {
                p.line += 1;
            }
            let r = ask_until(
                ask,
                || client.request::<lspm::Definition>(at(p, Some(rev))),
                |r| r.as_ref().is_ok_and(|r| !r.locations.is_empty()),
            )
            .await;
            same = Some(r.as_ref().is_ok_and(|r| {
                r.locations
                    .iter()
                    .any(|x| x.target == l.target && x.range == l.range)
            }));
        }
    }
    checks.add(
        "crash recovery",
        left.is_some()
            && back.state == LanguageState::Ready
            && after.pid != Some(pid)
            && errors_back == Some(true)
            && same != Some(false),
        format!(
            "left Ready as {left:?}; {:?} again after {:.1}s (message {:?}, pid {pid} → {:?}, restarts {}); \
             the unsaved error shown again: {errors_back:?}; definition below the unsaved line: {same:?}",
            back.state,
            took.as_secs_f64(),
            back.message,
            after.pid,
            after.restarts
        ),
    );
    edit(
        vec![bufm::TextEdit::new(body..body + broken.len(), "")],
        &mut rev,
    )
    .await;

    println!("CHECKLIST jdtls on {} ({file})", source.display());
    for (item, pass, detail) in &checks.0 {
        println!(
            "CHECK {item}: {} — {detail}",
            if *pass { "pass" } else { "FAIL" }
        );
    }
    drop(daemon);
    let failed: Vec<&str> = checks
        .0
        .iter()
        .filter(|l| !l.1)
        .map(|l| l.0.as_str())
        .collect();
    assert!(failed.is_empty(), "failed: {failed:?}");
}

/// The checklist's ways for JDT LS to fail (#621), each of which must end
/// visibly with what to do: a project whose `pom.xml` is broken, and a
/// Java runtime too old to run JDT LS (a JDK 21 named in
/// `lsp.jdtls.java_home`; a fake one, so the machine needs none).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn checklist_jdtls_failures() {
    if !enabled() {
        return;
    }
    let budget = Duration::from_secs(
        std::env::var("COQO_SMOKE_BUDGET")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(600),
    );
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    let mut checks = Checks::default();

    // A broken pom.xml: not XML, or a dependency that doesn't exist.
    let missing = "<dependencies>\n    <dependency>\n      <groupId>com.acme.nowhere</groupId>\n      \
                   <artifactId>nothing</artifactId>\n      <version>0.0.1</version>\n    </dependency>";
    for (what, from, to) in [
        ("not XML", "</dependencies>", "</dependencie>"),
        ("a missing dependency", "<dependencies>", missing),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        copy_tree(&repo().join("fixtures/checkout-service"), &project);
        let pom = project.join("checkout-app/pom.xml");
        let text = std::fs::read_to_string(&pom).unwrap();
        assert!(text.contains(from));
        std::fs::write(&pom, text.replacen(from, to, 1)).unwrap();
        eprintln!("checkout-app/pom.xml: {what}");
        let (daemon, client) = daemon_on(tmp.path(), &data, "", "checklist-jdtls-pom").await;
        let ws = client
            .request::<wsm::Open>(OpenParams {
                path: Some(project.display().to_string()),
                ..OpenParams::default()
            })
            .await
            .unwrap();
        let lang = row(&client, &ws.id, "java").await;
        client
            .request::<ism::Set>(ism::SetParams {
                workspace: ws.id.clone(),
                language: lang.id.clone(),
                on: true,
            })
            .await
            .unwrap();
        let (settled, took) = settle(&client, &ws.id, "java", budget).await;
        // A file of the broken module, open as the user would.
        client
            .request::<coqo_protocol::methods::buffer::Open>(
                coqo_protocol::methods::buffer::OpenParams {
                    workspace: ws.id.clone(),
                    root: ws.roots[0].id,
                    path: "checkout-app/src/main/java/com/acme/checkout/CheckoutService.java"
                        .into(),
                    replica: None,
                },
            )
            .await
            .unwrap();
        // A notice may follow Ready: give the import a moment to report.
        let said = std::cell::RefCell::new(Vec::new());
        let later = ask_until(
            Duration::from_secs(60),
            || async {
                let r = row(&client, &ws.id, "java").await;
                if !said.borrow().contains(&r.message) {
                    eprintln!("  the row says {:?}", r.message);
                    said.borrow_mut().push(r.message.clone());
                }
                Ok::<_, ()>(r)
            },
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.message
                        .as_deref()
                        .is_some_and(|m| m.contains("checkout-app"))
                })
            },
        )
        .await
        .unwrap();
        let diagnostics = client
            .request::<lspm::Diagnostics>(lspm::DocParams {
                workspace: ws.id.clone(),
                root: ws.roots[0].id,
                path: "checkout-app/src/main/java/com/acme/checkout/CheckoutService.java".into(),
                rev: None,
            })
            .await;
        eprintln!(
            "  the open file's diagnostics: {:?}",
            diagnostics.map(|d| d
                .diagnostics
                .iter()
                .map(|d| (d.severity, d.message.clone()))
                .take(5)
                .collect::<Vec<_>>())
        );
        drop(daemon);
        // The row shows one notice, the latest: on a machine whose Java has
        // no `javac`, every build says so after the import's own notice. The
        // daemon logs each one.
        let log = std::fs::read_to_string(data.join("checklist-jdtls-pom.log")).unwrap();
        // Without the log's colours.
        let mut plain = String::with_capacity(log.len());
        let mut rest = log.as_str();
        while let Some(i) = rest.find('\x1b') {
            plain.push_str(&rest[..i]);
            rest = rest[i..].find('m').map_or("", |j| &rest[i + j + 1..]);
        }
        plain.push_str(rest);
        let notices: Vec<String> = plain
            .lines()
            .filter_map(|l| l.split_once("notice=").map(|(_, n)| n.to_owned()))
            .collect();
        let about = notices.iter().find(|n| n.contains("checkout-app"));
        let item = format!("a broken pom.xml ({what}) is shown");
        checks.add(
            &item,
            settled.state != LanguageState::Indexing && about.is_some(),
            format!(
                "{:?} after {:.1}s; the notice {about:?}; the row now {:?}",
                settled.state,
                took.as_secs_f64(),
                later.message
            ),
        );
    }

    // A runtime too old for JDT LS.
    {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        copy_tree(&repo().join("fixtures/checkout-service"), &project);
        let jdk = tmp.path().join("jdk-21");
        std::fs::create_dir_all(jdk.join("bin")).unwrap();
        std::fs::write(jdk.join("bin/java"), "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::write(jdk.join("release"), "JAVA_VERSION=\"21.0.5\"\n").unwrap();
        let settings = format!("[lsp.jdtls]\njava_home = \"{}\"\n", jdk.display());
        let (daemon, client) =
            daemon_on(tmp.path(), &data, &settings, "checklist-jdtls-old-java").await;
        let ws = client
            .request::<wsm::Open>(OpenParams {
                path: Some(project.display().to_string()),
                ..OpenParams::default()
            })
            .await
            .unwrap();
        let lang = row(&client, &ws.id, "java").await;
        client
            .request::<ism::Set>(ism::SetParams {
                workspace: ws.id.clone(),
                language: lang.id.clone(),
                on: true,
            })
            .await
            .unwrap();
        let (settled, took) = settle(&client, &ws.id, "java", budget).await;
        checks.add(
            "a runtime too old says what to install",
            settled.state == LanguageState::Failed
                && settled
                    .message
                    .as_deref()
                    .is_some_and(|m| m.contains("Java 25") && m.contains("Install")),
            format!(
                "{:?} after {:.1}s: {:?}",
                settled.state,
                took.as_secs_f64(),
                settled.message
            ),
        );
        drop(daemon);
    }

    for (item, pass, detail) in &checks.0 {
        println!(
            "CHECK {item}: {} — {detail}",
            if *pass { "pass" } else { "FAIL" }
        );
    }
    let failed: Vec<&str> = checks
        .0
        .iter()
        .filter(|l| !l.1)
        .map(|l| l.0.as_str())
        .collect();
    assert!(failed.is_empty(), "failed: {failed:?}");
}

// ---- TypeScript, JavaScript and React (#625) -------------------------------

#[path = "real_servers/web.rs"]
mod web;

// ---- Mixed Java and Kotlin (#83) -------------------------------------------

/// The Maven modules' source folders of `fixtures/checkout-service`.
const CORE: &str = "checkout-core/src/main";
const APP: &str = "checkout-app/src/main";

/// A file of the fixture by its name (ADR 0041's cases name files so).
fn mixed_file(name: &str) -> String {
    let (dir, sub) = match name {
        "Order.java" => (CORE, "java/com/acme/checkout/order"),
        "OrderLine.kt" => (CORE, "kotlin/com/acme/checkout/order"),
        "Money.kt" | "DiscountRule.kt" | "SeasonalDiscountRule.kt" => {
            (CORE, "kotlin/com/acme/checkout/pricing")
        }
        "AbstractDiscountRule.java" | "VolumeDiscountRule.java" => {
            (CORE, "java/com/acme/checkout/pricing")
        }
        "LoyaltyClient.java" => (CORE, "java/com/acme/checkout/loyalty"),
        "PaymentGateway.java" => (CORE, "java/com/acme/checkout/payment"),
        "PaymentResult.kt" | "CardPaymentGateway.kt" => (CORE, "kotlin/com/acme/checkout/payment"),
        "DiscountService.kt" | "PricingConfig.kt" => (APP, "kotlin/com/acme/checkout"),
        "PricingConfigTest.java" => ("checkout-app/src/test", "java/com/acme/checkout"),
        "DiscountServiceTest.kt" => ("checkout-app/src/test", "kotlin/com/acme/checkout"),
        _ => (APP, "java/com/acme/checkout"),
    };
    format!("{dir}/{sub}/{name}")
}

/// The 0-based line of the first line of `name` containing `sub`.
fn mixed_line(project: &Path, name: &str, sub: &str) -> u32 {
    let text = std::fs::read_to_string(project.join(mixed_file(name))).unwrap();
    text.lines()
        .position(|l| l.contains(sub))
        .unwrap_or_else(|| panic!("{sub:?} is not in {name}")) as u32
}

/// The position of `token` at or after `at` on the first line of `name`
/// containing `at` (spike S1's rule).
fn mixed_pos(project: &Path, name: &str, at: &str, token: &str) -> Pos {
    let text = std::fs::read_to_string(project.join(mixed_file(name))).unwrap();
    let (n, line) = text
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains(at))
        .unwrap_or_else(|| panic!("{at:?} is not in {name}"));
    let start = line.find(at).unwrap();
    let col = line[start..]
        .find(token)
        .map(|i| start + i)
        .or_else(|| line.find(token))
        .unwrap();
    Pos::new(n as u32, col as u32)
}

/// Whether `l` is in file `name` and, with a `sub`, covers the line
/// containing it.
fn mixed_hit(project: &Path, l: &Location, name: &str, sub: Option<&str>) -> bool {
    let Target::Workspace { path, .. } = &l.target else {
        return false;
    };
    if !path.ends_with(&format!("/{name}")) {
        return false;
    }
    let Some(sub) = sub else { return true };
    // `a | b`: either line (the spike took either too).
    sub.split(" | ").any(|sub| {
        let line = mixed_line(project, name, sub);
        l.range.start.line <= line && line <= l.range.end.line.max(l.range.start.line)
    })
}

fn mixed_brief(l: &Location) -> String {
    match &l.target {
        Target::Workspace { path, .. } => format!(
            "{}:{}",
            path.rsplit('/').next().unwrap_or(path),
            l.range.start.line + 1
        ),
        Target::External { path } => format!("external {path}"),
        Target::Virtual { name, .. } => format!("virtual {name}"),
    }
}

type Want = &'static [(&'static str, Option<&'static str>)];

/// ADR 0041's navigation cases that #83 covers: kind, id, file, the text
/// the position is on, the token, and what must be found.
const MIXED_CASES: &[(&str, &str, &str, &str, &str, Want)] = &[
    (
        "definition",
        "D01 J→K method",
        "CheckoutService.java",
        "discounts.volumeDiscount(order)",
        "volumeDiscount",
        &[("DiscountService.kt", Some("fun volumeDiscount("))],
    ),
    (
        "definition",
        "D02 J→K class (field type)",
        "CheckoutService.java",
        "private final DiscountService discounts;",
        "DiscountService",
        &[("DiscountService.kt", Some("class DiscountService("))],
    ),
    (
        "definition",
        "D03 J→K top-level fn (@JvmName)",
        "Order.java",
        "return Money.roundToCents(sum);",
        "roundToCents",
        &[("Money.kt", Some("fun roundToCents("))],
    ),
    (
        "definition",
        "D04 J→K extension fn",
        "AbstractDiscountRule.java",
        "return Money.percent(",
        "percent",
        &[("Money.kt", Some("fun BigDecimal.percent("))],
    ),
    (
        "definition",
        "D05 J→K data class getter",
        "Order.java",
        "count += line.getQuantity();",
        "getQuantity",
        &[("OrderLine.kt", Some("val quantity: Int"))],
    ),
    (
        "definition",
        "D06 J→K companion @JvmStatic",
        "PricingConfigTest.java",
        "PricingConfig.defaults();",
        "defaults",
        &[("PricingConfig.kt", Some("fun defaults()"))],
    ),
    (
        "definition",
        "D07 J→K Companion.fn",
        "PricingConfigTest.java",
        "PricingConfig.Companion.volumeOnly(",
        "volumeOnly",
        &[("PricingConfig.kt", Some("fun volumeOnly("))],
    ),
    (
        "definition",
        "D08 J→K const val",
        "PricingConfiguration.java",
        "> PricingConfig.MAX_ALLOWED_PERCENT)",
        "MAX_ALLOWED_PERCENT",
        &[("PricingConfig.kt", Some("const val MAX_ALLOWED_PERCENT"))],
    ),
    (
        "definition",
        "D09 J→K is-property getter",
        "CheckoutController.java",
        "result.isApproved()",
        "isApproved",
        &[("PaymentResult.kt", Some("val isApproved: Boolean"))],
    ),
    (
        "definition",
        "D10 J→K @JvmOverloads ctor",
        "PricingConfiguration.java",
        "return new CardPaymentGateway();",
        "CardPaymentGateway",
        &[("CardPaymentGateway.kt", Some("class CardPaymentGateway"))],
    ),
    (
        "definition",
        "D11 J→K implemented interface",
        "AbstractDiscountRule.java",
        "implements DiscountRule",
        "DiscountRule",
        &[("DiscountRule.kt", Some("interface DiscountRule"))],
    ),
    (
        "definition",
        "D12 K→J method",
        "DiscountService.kt",
        "val subtotal = order.subtotal()",
        "subtotal()",
        &[("Order.java", Some("public BigDecimal subtotal()"))],
    ),
    (
        "definition",
        "D13 K→J getter as property",
        "DiscountService.kt",
        "loyalty.isMember(order.customerId)",
        "customerId",
        &[("Order.java", Some("public String getCustomerId()"))],
    ),
    (
        "definition",
        "D14 K→J interface method",
        "DiscountService.kt",
        "loyalty.isMember(order.customerId)",
        "isMember",
        &[("LoyaltyClient.java", Some("boolean isMember("))],
    ),
    (
        "definition",
        "D15 K→J superclass",
        "SeasonalDiscountRule.kt",
        ") : AbstractDiscountRule(",
        "AbstractDiscountRule",
        &[(
            "AbstractDiscountRule.java",
            Some("public abstract class AbstractDiscountRule | protected AbstractDiscountRule("),
        )],
    ),
    (
        "definition",
        "D16 J→J control",
        "CheckoutService.java",
        "Order order = orders.create(req);",
        "create",
        &[("OrderRepository.java", Some("public Order create("))],
    ),
    (
        "definition",
        "D17 K→K control",
        "OrderLine.kt",
        "fun total(): BigDecimal = roundToCents(",
        "roundToCents",
        &[("Money.kt", Some("fun roundToCents("))],
    ),
    (
        "references",
        "R01 K decl, used from Java",
        "DiscountService.kt",
        "fun volumeDiscount(",
        "volumeDiscount",
        &[
            (
                "CheckoutService.java",
                Some("discounts.volumeDiscount(order)"),
            ),
            ("DiscountServiceTest.kt", None),
        ],
    ),
    (
        "references",
        "R02 K top-level fn, used from Java and Kotlin",
        "Money.kt",
        "fun roundToCents(",
        "roundToCents",
        &[
            ("Order.java", Some("return Money.roundToCents(sum);")),
            ("Order.java", Some("this.discount = Money.roundToCents(")),
            ("OrderLine.kt", Some("roundToCents(unitPrice")),
            ("DiscountService.kt", Some("return roundToCents(")),
        ],
    ),
    (
        "references",
        "R03 J decl, used from Kotlin and Java",
        "Order.java",
        "public BigDecimal subtotal()",
        "subtotal",
        &[
            (
                "DiscountService.kt",
                Some("val subtotal = order.subtotal()"),
            ),
            ("SeasonalDiscountRule.kt", Some("order.subtotal()")),
            (
                "AbstractDiscountRule.java",
                Some("Money.percent(order.subtotal()"),
            ),
            ("CheckoutService.java", Some("order.subtotal()")),
        ],
    ),
    (
        "references",
        "R04 K property, used from Java",
        "OrderLine.kt",
        "val quantity: Int",
        "quantity",
        &[
            ("Order.java", Some("count += line.getQuantity();")),
            (
                "VolumeDiscountRule.java",
                Some("line.getQuantity() >= threshold"),
            ),
        ],
    ),
    (
        "references",
        "R05 J use of a K fn: Kotlin uses too",
        "CheckoutService.java",
        "discounts.volumeDiscount(order)",
        "volumeDiscount",
        &[
            (
                "CheckoutService.java",
                Some("discounts.volumeDiscount(order)"),
            ),
            ("DiscountServiceTest.kt", None),
        ],
    ),
    (
        "references",
        "R06 K use of a J method: Java uses too",
        "DiscountService.kt",
        "val subtotal = order.subtotal()",
        "subtotal()",
        &[
            ("CheckoutService.java", Some("order.subtotal()")),
            (
                "AbstractDiscountRule.java",
                Some("Money.percent(order.subtotal()"),
            ),
            ("SeasonalDiscountRule.kt", Some("order.subtotal()")),
        ],
    ),
    (
        "implementation",
        "I01 K interface → J and K impls",
        "DiscountRule.kt",
        "interface DiscountRule",
        "DiscountRule",
        &[
            (
                "AbstractDiscountRule.java",
                Some("public abstract class AbstractDiscountRule"),
            ),
            (
                "SeasonalDiscountRule.kt",
                Some("class SeasonalDiscountRule("),
            ),
        ],
    ),
    (
        "implementation",
        "I02 J interface → K impl",
        "PaymentGateway.java",
        "public interface PaymentGateway",
        "PaymentGateway",
        &[("CardPaymentGateway.kt", Some("class CardPaymentGateway"))],
    ),
    (
        "implementation",
        "I03 J abstract method → J and K overrides",
        "AbstractDiscountRule.java",
        "protected abstract boolean appliesTo(",
        "appliesTo",
        &[
            (
                "VolumeDiscountRule.java",
                Some("protected boolean appliesTo("),
            ),
            ("SeasonalDiscountRule.kt", Some("override fun appliesTo(")),
        ],
    ),
];

/// The real-server checklist of #83: Java and Kotlin in one Maven project
/// (`fixtures/checkout-service`), JDT LS for `.java` and kotlin-lsp for
/// `.kt`, through a real `coqod` as the UI asks. Both languages are turned
/// on in the bolt; then:
///
/// - the glue: the Kotlin classes reach JDT LS, and Java that uses Kotlin
///   has no errors (S03);
/// - ADR 0041's navigation cases: definition both ways (D01–D17),
///   references (R01–R06), implementations (I01–I03), workspace symbols
///   (W01, W02), each through the daemon's routes;
/// - an edit: a new Kotlin function used from Java navigates before any
///   compile, and saving the Kotlin file clears Java's error (compile on
///   save), timed against S1's 3.1 s.
///
/// Prints a `CHECK` line per item, and fails naming the ones that failed.
/// `COQO_SMOKE_DATA_DIR`, `COQO_SMOKE_BUDGET`: as for the smoke tests.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn checklist_jvm_mixed() {
    use coqo_protocol::methods::buffer as bufm;
    if !enabled() {
        return;
    }
    let budget = budget();
    let ask = Duration::from_secs(90);
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("checkout-service");
    copy_tree(&repo().join("fixtures/checkout-service"), &project);
    let (daemon, client) = daemon_on(tmp.path(), &data, "", "checklist-jvm-mixed").await;
    let mut checks = Checks::default();
    let ws = client
        .request::<wsm::Open>(OpenParams {
            path: Some(project.display().to_string()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    let root = ws.roots[0].id;
    let wid = ws.id.clone();
    let at = |name: &str, p: Pos| AtParams {
        workspace: wid.clone(),
        root,
        path: mixed_file(name),
        at: p,
        rev: None,
    };

    // 1. Both languages on: each reaches Ready with its own server.
    let t0 = Instant::now();
    for ext in ["java", "kt"] {
        let lang = row(&client, &wid, ext).await;
        client
            .request::<ism::Set>(ism::SetParams {
                workspace: wid.clone(),
                language: lang.id.clone(),
                on: true,
            })
            .await
            .unwrap();
    }
    let mut versions = Vec::new();
    for (ext, server) in [("java", "jdtls"), ("kt", "kotlin-lsp")] {
        let (ready, took) = settle(&client, &wid, ext, budget).await;
        let info = client
            .request::<lspm::Servers>(lspm::ServersParams {
                workspace: wid.clone(),
            })
            .await
            .unwrap()
            .servers
            .into_iter()
            .find(|s| s.id == server)
            .unwrap();
        let version = info.command.version.clone();
        versions.push(format!("{server} {version:?}"));
        checks.add(
            &format!("routing: .{ext} runs {server}"),
            ready.server == server && ready.state == LanguageState::Ready,
            format!(
                "{} {:?} after {:.1}s, message {:?}, version {version:?}",
                ready.server,
                ready.state,
                took.as_secs_f64(),
                ready.message
            ),
        );
        assert_eq!(
            ready.state,
            LanguageState::Ready,
            "{server} never got ready"
        );
    }
    eprintln!("both ready after {:.1}s", t0.elapsed().as_secs_f64());

    // 2. The glue: the Kotlin classes reach JDT LS's classpath.
    let t = Instant::now();
    let lib = project
        .join("checkout-app/target/coqo-kotlin-classes/com/acme/checkout/DiscountService.class");
    let classpath = project.join("checkout-app/.classpath");
    let entry =
        || std::fs::read_to_string(&classpath).is_ok_and(|c| c.contains("coqo-kotlin-classes"));
    while t.elapsed() < budget && !(lib.is_file() && entry()) {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    checks.add(
        "glue: Kotlin classes on JDT LS's classpath",
        lib.is_file() && entry(),
        format!(
            "after {:.1}s: the copied class {}, the .classpath entry {}",
            t.elapsed().as_secs_f64(),
            lib.is_file(),
            entry()
        ),
    );
    let java_doc = |name: &str, rev: Option<u64>| DocParams {
        workspace: wid.clone(),
        root,
        path: mixed_file(name),
        rev,
    };
    let t = Instant::now();
    let clean = ask_until(
        Duration::from_secs(120),
        || client.request::<lspm::Diagnostics>(java_doc("CheckoutService.java", None)),
        |r| r.is_ok() && errors(r).is_empty(),
    )
    .await;
    checks.add(
        "S03 Java file using Kotlin is clean",
        clean.is_ok() && errors(&clean).is_empty(),
        format!(
            "after {:.1}s: {:?}",
            t.elapsed().as_secs_f64(),
            errors(&clean)
        ),
    );

    // 3. Navigation: ADR 0041's cases.
    for (kind, id, file, at_text, token, want) in MIXED_CASES {
        let p = mixed_pos(&project, file, at_text, token);
        let t = Instant::now();
        let ok = |r: &Result<NavResult, coqo_protocol::ProtocolError>| {
            r.as_ref().is_ok_and(|r| {
                want.iter()
                    .all(|(n, s)| r.locations.iter().any(|l| mixed_hit(&project, l, n, *s)))
            })
        };
        let r = ask_until(
            ask,
            || async {
                match *kind {
                    "definition" => client.request::<lspm::Definition>(at(file, p)).await,
                    "implementation" => client.request::<lspm::Implementation>(at(file, p)).await,
                    _ => {
                        client
                            .request::<lspm::References>(ReferencesParams {
                                workspace: wid.clone(),
                                root,
                                path: mixed_file(file),
                                at: p,
                                rev: None,
                                include_declaration: false,
                            })
                            .await
                    }
                }
            },
            ok,
        )
        .await;
        checks.add(
            id,
            ok(&r),
            format!(
                "{:.2}s: {:?}",
                t.elapsed().as_secs_f64(),
                r.as_ref().map(|r| (
                    r.locations.iter().map(mixed_brief).collect::<Vec<_>>(),
                    r.problems.clone()
                ))
            ),
        );
    }
    for (id, query, file) in [
        (
            "W01 workspace symbol, Kotlin class",
            "DiscountService",
            "DiscountService.kt",
        ),
        (
            "W02 workspace symbol, Java class",
            "AbstractDiscountRule",
            "AbstractDiscountRule.java",
        ),
    ] {
        let found = |r: &Result<lspm::WorkspaceSymbolsResult, coqo_protocol::ProtocolError>| {
            r.as_ref().is_ok_and(|r| {
                r.symbols.iter().any(
                    |s| matches!(&s.target, Target::Workspace { path, .. } if path.ends_with(file)),
                )
            })
        };
        let r = ask_until(
            ask,
            || {
                client.request::<lspm::WorkspaceSymbols>(lspm::WorkspaceSymbolsParams {
                    workspace: wid.clone(),
                    query: query.into(),
                    limit: Some(50),
                })
            },
            found,
        )
        .await;
        checks.add(
            id,
            found(&r),
            format!(
                "{:?}",
                r.as_ref().map(|r| r
                    .symbols
                    .iter()
                    .take(4)
                    .map(|s| (s.name.clone(), s.server.clone()))
                    .collect::<Vec<_>>())
            ),
        );
    }

    // 4. An edit: a new Kotlin function, used from Java.
    let open = async |name: &str| {
        let o = client
            .request::<bufm::Open>(bufm::OpenParams {
                workspace: wid.clone(),
                root,
                path: mixed_file(name),
                replica: None,
            })
            .await
            .unwrap();
        let w = client
            .subscribe::<bufm::Changes>(bufm::ChangesParams { buffer: o.buffer }, None)
            .await
            .unwrap();
        (o, w)
    };
    let edit = async |o: &bufm::OpenResult,
                      w: &mut coqo_protocol::Subscription<bufm::Changes>,
                      rev: &mut u64,
                      at: usize,
                      text: &str| {
        client
            .notify::<bufm::Edit>(bufm::EditParams {
                buffer: o.buffer,
                replica: o.replica.clone(),
                base_rev: *rev,
                client_seq: *rev + 1,
                edits: vec![bufm::TextEdit::insert(at, text)],
            })
            .await
            .unwrap();
        *rev += 1;
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(20), w.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if ev.event.rev >= *rev {
                break;
            }
        }
    };
    let (kt, mut kt_w) = open("DiscountService.kt").await;
    let (java, mut java_w) = open("CheckoutService.java").await;
    let (mut kt_rev, mut java_rev) = (kt.rev, java.rev);
    let fun = "\n    fun loyaltyBonus(order: Order): BigDecimal = BigDecimal.ONE\n";
    let kt_at = kt.text.rfind('}').unwrap();
    edit(&kt, &mut kt_w, &mut kt_rev, kt_at, fun).await;
    let fun_line = kt.text[..kt_at].matches('\n').count() as u32 + 1;
    let anchor = "BigDecimal discount = discounts.volumeDiscount(order);";
    let java_at = java.text.find(anchor).unwrap() + anchor.len();
    let call = "\n        discounts.loyaltyBonus(order);";
    edit(&java, &mut java_w, &mut java_rev, java_at, call).await;
    client
        .request::<bufm::Save>(bufm::SaveParams {
            buffer: java.buffer,
            force: false,
        })
        .await
        .unwrap();
    let call_pos = Pos::new(java.text[..java_at].matches('\n').count() as u32 + 1, 18);
    let in_kt = |l: &Location, line: u32| {
        matches!(&l.target, Target::Workspace { path, .. } if path.ends_with("DiscountService.kt"))
            && l.range.start.line == line
    };
    let t = Instant::now();
    let early = ask_until(
        ask,
        || {
            client.request::<lspm::Definition>(AtParams {
                rev: Some(java_rev),
                ..at("CheckoutService.java", call_pos)
            })
        },
        |r| {
            r.as_ref()
                .is_ok_and(|r| r.locations.iter().any(|l| in_kt(l, fun_line)))
        },
    )
    .await;
    checks.add(
        "edit: J→K definition of a new Kotlin fn before any compile",
        early
            .as_ref()
            .is_ok_and(|r| r.locations.iter().any(|l| in_kt(l, fun_line))),
        format!(
            "after {:.2}s: {:?}",
            t.elapsed().as_secs_f64(),
            early
                .as_ref()
                .map(|r| r.locations.iter().map(mixed_brief).collect::<Vec<_>>())
        ),
    );
    let ours = |r: &Result<DiagnosticsResult, coqo_protocol::ProtocolError>| {
        errors(r)
            .into_iter()
            .filter(|e| e.contains("loyaltyBonus"))
            .collect::<Vec<_>>()
    };
    let before = ask_until(
        Duration::from_secs(30),
        || client.request::<lspm::Diagnostics>(java_doc("CheckoutService.java", Some(java_rev))),
        |r| !ours(r).is_empty(),
    )
    .await;
    let t = Instant::now();
    client
        .request::<bufm::Save>(bufm::SaveParams {
            buffer: kt.buffer,
            force: false,
        })
        .await
        .unwrap();
    let after = ask_until(
        Duration::from_secs(60),
        || client.request::<lspm::Diagnostics>(java_doc("CheckoutService.java", Some(java_rev))),
        |r| r.is_ok() && ours(r).is_empty(),
    )
    .await;
    let took = t.elapsed();
    checks.add(
        "compile on save: Java's error clears",
        !ours(&before).is_empty() && after.is_ok() && ours(&after).is_empty(),
        format!(
            "error before the save {:?}; cleared {:.2}s after it (S1: about 3.1 s, a 2.3 s \
             compile and 0.8 s for JDT LS); errors now {:?}",
            ours(&before),
            took.as_secs_f64(),
            errors(&after)
        ),
    );
    let _ = (kt_rev, &mut kt_w, &mut java_w);

    println!(
        "CHECKLIST jvm-mixed on fixtures/checkout-service ({})",
        versions.join(", ")
    );
    for (item, pass, detail) in &checks.0 {
        println!(
            "CHECK {item}: {} — {detail}",
            if *pass { "pass" } else { "FAIL" }
        );
    }
    drop(daemon);
    let failed: Vec<&str> = checks
        .0
        .iter()
        .filter(|l| !l.1)
        .map(|l| l.0.as_str())
        .collect();
    assert!(failed.is_empty(), "failed: {failed:?}");
}

// ---- Go's real-server checklist (#622) -----------------------------------

#[path = "real_servers/go.rs"]
mod go;
