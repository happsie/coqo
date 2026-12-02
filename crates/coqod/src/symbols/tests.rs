// SPDX-License-Identifier: Apache-2.0

//! `symbols/*` through a real protocol client, with real files, the file
//! watcher and the buffer service.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use coqo_protocol::methods::buffer::{self as bufm, EditParams, OpenResult, TextEdit};
use coqo_protocol::methods::editor::Position;
use coqo_protocol::methods::symbols::{
    self as sm, Confidence, PositionParams, ReferenceConfidence, ReferencesParams, SearchParams,
    SearchResult, SymbolSource,
};
use coqo_protocol::methods::syntax::SymbolKind;
use coqo_protocol::methods::workspace::{self as wsm, RootId, WorkspaceId};
use coqo_protocol::{Client, ClientConfig, ProtocolError, Router, Server, ServerConfig};
use coqo_storage::DataDirs;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use super::{SEARCH_WAIT, SymbolService, register};
use crate::buffers::{self, BufferConfig, BufferService};
use crate::workspace::{self, WatchConfig, WorkspaceService};

const TIMEOUT: Duration = Duration::from_secs(10);

fn write(root: &Path, rel: &str, contents: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    // Aside and renamed, so the watcher never sees it half-written.
    let tmp = p.with_extension("tmp~");
    fs::write(&tmp, contents).unwrap();
    fs::rename(tmp, p).unwrap();
}

struct Daemon {
    buffers: Arc<BufferService>,
    symbols: Arc<SymbolService>,
    client: Client,
    workspace: WorkspaceId,
    root: RootId,
    shutdown: CancellationToken,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl Daemon {
    async fn start(data: &Path, folder: &Path) -> Self {
        let d = Self::start_building(data, folder).await;
        assert!(
            d.symbols.wait_ready(&d.workspace, TIMEOUT).await,
            "the index catches up"
        );
        d
    }

    /// Open `folder` without waiting for its index.
    async fn start_building(data: &Path, folder: &Path) -> Self {
        Self::open_folder(data, folder, false).await
    }

    /// Open `folder` with its index held before it compares with the
    /// files, until `symbols.held` is set to `false`.
    async fn start_held(data: &Path, folder: &Path) -> Self {
        Self::open_folder(data, folder, true).await
    }

    async fn open_folder(data: &Path, folder: &Path, held: bool) -> Self {
        let dirs = DataDirs::at(data);
        let watch = WatchConfig {
            debounce: Duration::from_millis(30),
            ..WatchConfig::default()
        };
        let workspaces = Arc::new(WorkspaceService::open_with(dirs.clone(), watch).unwrap());
        let buffers = BufferService::new(
            Arc::clone(&workspaces),
            dirs.clone(),
            BufferConfig::default(),
        );
        let shutdown = CancellationToken::new();
        let symbols = SymbolService::new(
            Arc::clone(&workspaces),
            Arc::clone(&buffers),
            Some(dirs),
            shutdown.clone(),
        );
        symbols.held.send_replace(held);
        let router = workspace::register(Router::new(), workspaces);
        let router = buffers::register(router, Arc::clone(&buffers));
        let router = register(router, Arc::clone(&symbols));
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        let (client_io, server_io) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move { server.serve(server_io).await });
        let (client, _) = Client::connect(client_io, ClientConfig::new("test", "test"))
            .await
            .unwrap();
        let info = client
            .request::<wsm::Open>(wsm::OpenParams {
                path: Some(folder.to_str().unwrap().to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        Self {
            buffers,
            symbols,
            client,
            workspace: info.id,
            root: info.roots[0].id,
            shutdown,
        }
    }

    fn params(&self, query: &str) -> SearchParams {
        SearchParams {
            workspace: self.workspace.clone(),
            query: query.into(),
            kinds: None,
            path: None,
            limit: None,
        }
    }

    async fn search_with(&self, p: SearchParams) -> SearchResult {
        self.client.request::<sm::Search>(p).await.unwrap()
    }

    async fn search(&self, query: &str) -> SearchResult {
        self.search_with(self.params(query)).await
    }

    /// `path:line:container.name` of each result (1-based lines).
    async fn found(&self, query: &str) -> Vec<String> {
        places(&self.search(query).await)
    }

    /// Wait until `query` finds exactly `expected`.
    async fn wait_found(&self, query: &str, expected: &[&str]) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let got = self.found(query).await;
            if got == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{query}: {got:?} != {expected:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn at(&self, path: &str, line: u32, character: u32) -> PositionParams {
        PositionParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: path.into(),
            position: Position::new(line, character),
        }
    }

    async fn open(&self, rel: &str) -> OpenResult {
        self.client
            .request::<bufm::Open>(bufm::OpenParams {
                workspace: self.workspace.clone(),
                root: self.root,
                path: rel.to_owned(),
                replica: None,
            })
            .await
            .unwrap()
    }

    /// Type `text` at the start of the open buffer, unsaved.
    async fn type_at_start(&self, open: &OpenResult, text: &str) {
        self.client
            .notify::<bufm::Edit>(EditParams {
                buffer: open.buffer,
                replica: open.replica.clone(),
                base_rev: open.rev,
                client_seq: 1,
                edits: vec![TextEdit::new(0..0, text)],
            })
            .await
            .unwrap();
        let deadline = Instant::now() + TIMEOUT;
        while self.buffers.rev(open.buffer) == Some(open.rev) {
            assert!(Instant::now() < deadline, "the edit lands");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

fn places(r: &SearchResult) -> Vec<String> {
    r.symbols
        .iter()
        .map(|s| {
            let mut c = s.container.join(".");
            if !c.is_empty() {
                c.push('.');
            }
            format!("{}:{}:{c}{}", s.path, s.range.start.line + 1, s.name)
        })
        .collect()
}

const CHECKOUT_JAVA: &str = "package shop;\n\nimport shop.Cart;\n\npublic class CheckoutService {\n    public long place(Cart cart) {\n        return cart.total();\n    }\n}\n";
const CART_KT: &str =
    "package shop\n\nclass Cart {\n    fun total(): Long {\n        return 1\n    }\n}\n";

fn project() -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    write(
        root,
        "src/main/java/shop/CheckoutService.java",
        CHECKOUT_JAVA,
    );
    write(root, "src/main/kotlin/shop/Cart.kt", CART_KT);
    write(
        root,
        "web/src/cart.ts",
        "export function placeOrder(n: number) { return n }\nexport class WebCart {}\n",
    );
    // Ignored and data files are not indexed.
    write(root, ".gitignore", "build/\n");
    write(
        root,
        "build/Generated.java",
        "class GeneratedPlace { void place() {} }\n",
    );
    write(root, "package.json", "{\"place\": 1}\n");
    folder
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn searches_definitions_across_languages_and_respects_ignores() {
    let (data, folder) = (tempfile::tempdir().unwrap(), project());
    let d = Daemon::start(data.path(), folder.path()).await;
    let r = d.search("place").await;
    assert_eq!(
        places(&r),
        [
            "src/main/java/shop/CheckoutService.java:6:CheckoutService.place",
            "web/src/cart.ts:1:placeOrder",
        ]
    );
    assert!(!r.indexing && !r.truncated);
    assert_eq!(r.files, 3, "the three code files, nothing ignored");
    let s = &r.symbols[0];
    assert_eq!((s.kind, s.language.as_str()), (SymbolKind::Method, "java"));
    assert_eq!(s.range.start, Position::new(5, 16));
    assert_eq!(s.positions, [0, 1, 2, 3, 4]);
    assert_eq!(s.source, SymbolSource::Index);

    // Filters: kinds, a path glob, a bare word, and the limit.
    let mut p = d.params("cart");
    p.kinds = Some(vec![SymbolKind::Class]);
    assert_eq!(
        places(&d.search_with(p).await),
        [
            "src/main/kotlin/shop/Cart.kt:3:Cart",
            "web/src/cart.ts:2:WebCart"
        ]
    );
    let mut p = d.params("cart");
    p.path = Some("*.kt".into());
    assert_eq!(
        places(&d.search_with(p).await),
        ["src/main/kotlin/shop/Cart.kt:3:Cart"]
    );
    let mut p = d.params("place");
    p.path = Some("web".into());
    assert_eq!(
        places(&d.search_with(p).await),
        ["web/src/cart.ts:1:placeOrder"]
    );
    let mut p = d.params("t");
    p.limit = Some(1);
    let r = d.search_with(p).await;
    assert_eq!(r.symbols.len(), 1);
    assert!(r.truncated && r.total > 1);
    let mut p = d.params("x");
    p.limit = Some(sm::MAX_SEARCH_LIMIT + 1);
    assert!(matches!(
        d.client.request::<sm::Search>(p).await,
        Err(ProtocolError::Rpc(_))
    ));
    let mut p = d.params("x");
    p.path = Some("[".into());
    assert!(d.client.request::<sm::Search>(p).await.is_err());
}

/// While the index is built, a search waits for it: at most `SEARCH_WAIT`,
/// then it answers with what there is and `indexing`; and as soon as the
/// index catches up, with all of it. So a client asking again while
/// `indexing` is set needs no timer of its own (#651).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_waits_for_the_index_being_built() {
    let (data, folder) = (tempfile::tempdir().unwrap(), project());
    let d = Daemon::start_held(data.path(), folder.path()).await;
    let ws = d.symbols.index_of(&d.workspace).await.unwrap();

    let asked = Instant::now();
    let r = d.search("place").await;
    assert!(r.indexing, "held, so not caught up");
    assert!(asked.elapsed() >= SEARCH_WAIT, "{:?}", asked.elapsed());

    let search = tokio::spawn({
        let (client, p) = (d.client.clone(), d.params("place"));
        async move { client.request::<sm::Search>(p).await.unwrap() }
    });
    // The index catches up while that search waits for it.
    let deadline = Instant::now() + TIMEOUT;
    while ws.ready.receiver_count() == 0 {
        assert!(Instant::now() < deadline, "the search waits for the index");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    d.symbols.held.send_replace(false);
    let r = tokio::time::timeout(TIMEOUT, search)
        .await
        .expect("the search answers once the index caught up")
        .unwrap();
    assert!(!r.indexing);
    assert_eq!(
        places(&r),
        [
            "src/main/java/shop/CheckoutService.java:6:CheckoutService.place",
            "web/src/cart.ts:1:placeOrder",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn follows_new_changed_renamed_and_deleted_files() {
    let (data, folder) = (tempfile::tempdir().unwrap(), project());
    let root = folder.path();
    let d = Daemon::start(data.path(), root).await;

    write(
        root,
        "web/src/refund.ts",
        "export function refundOrder() {}\n",
    );
    d.wait_found("refundOrder", &["web/src/refund.ts:1:refundOrder"])
        .await;

    write(
        root,
        "web/src/refund.ts",
        "\nexport function issueRefund() {}\n",
    );
    d.wait_found("issueRefund", &["web/src/refund.ts:2:issueRefund"])
        .await;
    d.wait_found("refundOrder", &[]).await;

    fs::rename(
        root.join("web/src/refund.ts"),
        root.join("web/src/money.ts"),
    )
    .unwrap();
    d.wait_found("issueRefund", &["web/src/money.ts:2:issueRefund"])
        .await;

    // A whole folder renamed, then deleted.
    fs::rename(root.join("web"), root.join("app")).unwrap();
    d.wait_found("placeOrder", &["app/src/cart.ts:1:placeOrder"])
        .await;
    fs::remove_dir_all(root.join("app")).unwrap();
    d.wait_found("placeOrder", &[]).await;

    // A file that becomes ignored goes.
    write(root, ".gitignore", "build/\nsrc/main/kotlin/\n");
    d.wait_found("Cart", &[]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsaved_buffer_text_takes_the_place_of_the_file() {
    let (data, folder) = (tempfile::tempdir().unwrap(), project());
    let d = Daemon::start(data.path(), folder.path()).await;
    let open = d.open("web/src/cart.ts").await;
    d.type_at_start(&open, "export function draftCheckout() {}\n")
        .await;
    let r = d.search("draftCheckout").await;
    assert_eq!(places(&r), ["web/src/cart.ts:1:draftCheckout"]);
    assert_eq!(r.symbols[0].source, SymbolSource::Buffer);
    // The rest of the file moved down a line, as the buffer has it.
    assert_eq!(
        d.found("placeOrder").await,
        ["web/src/cart.ts:2:placeOrder"]
    );
    // Nothing was written.
    assert!(
        !fs::read_to_string(folder.path().join("web/src/cart.ts"))
            .unwrap()
            .contains("draft")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_starts_warm_from_the_saved_index() {
    let (data, folder) = (tempfile::tempdir().unwrap(), project());
    {
        let d = Daemon::start(data.path(), folder.path()).await;
        assert_eq!(d.symbols.parsed(&d.workspace), 3);
        // Closing the workspace stops its watcher and saves its index.
        d.client
            .request::<wsm::Close>(wsm::WorkspaceParams {
                id: d.workspace.clone(),
            })
            .await
            .unwrap();
        let deadline = Instant::now() + TIMEOUT;
        while d.symbols.following(&d.workspace) {
            assert!(
                Instant::now() < deadline,
                "the index stops with its workspace"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let saved = fs::read_dir(data.path().join("workspaces"))
        .unwrap()
        .flatten()
        .any(|ws| ws.path().join("symbols.idx").is_file());
    assert!(saved, "the index is in the workspace's data folder");

    // A file changed while the daemon was off.
    write(
        folder.path(),
        "web/src/cart.ts",
        "export function placeOrderLater() {}\n",
    );
    let d = Daemon::start(data.path(), folder.path()).await;
    assert_eq!(
        d.symbols.parsed(&d.workspace),
        1,
        "only the changed file is read again"
    );
    assert_eq!(
        d.found("place").await,
        [
            "src/main/java/shop/CheckoutService.java:6:CheckoutService.place",
            "web/src/cart.ts:1:placeOrderLater",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn definition_and_references_across_java_and_kotlin() {
    let (data, folder) = (tempfile::tempdir().unwrap(), project());
    let d = Daemon::start(data.path(), folder.path()).await;
    let java = "src/main/java/shop/CheckoutService.java";
    // `cart.total()` on line 7 (0-based 6), `total` at character 20.
    let r = d
        .client
        .request::<sm::DefinitionAt>(d.at(java, 6, 21))
        .await
        .unwrap();
    assert!(r.approximate);
    let id = r.identifier.unwrap();
    assert_eq!(
        (id.name.as_str(), id.qualifier.as_deref()),
        ("total", Some("cart"))
    );
    let def = &r.definitions[0];
    assert_eq!(def.path, "src/main/kotlin/shop/Cart.kt");
    assert_eq!(def.range.start, Position::new(3, 8));
    assert_eq!(def.container, ["Cart"]);
    // `cart` is declared `Cart`: a member of the imported type, resolved.
    assert_eq!(def.confidence, Confidence::Member);
    assert!(r.resolved && !r.external);

    // The parameter `cart` is a local.
    let r = d
        .client
        .request::<sm::DefinitionAt>(d.at(java, 6, 16))
        .await
        .unwrap();
    assert_eq!(r.definitions[0].confidence, Confidence::Local);
    assert_eq!(r.definitions[0].range.start, Position::new(5, 27));

    let r = d
        .client
        .request::<sm::ReferencesAt>(ReferencesParams {
            at: d.at("src/main/kotlin/shop/Cart.kt", 3, 9),
            limit: None,
        })
        .await
        .unwrap();
    let refs: Vec<(String, u32, bool)> = r
        .references
        .iter()
        .map(|r| (r.path.clone(), r.range.start.line, r.definition))
        .collect();
    assert_eq!(
        refs,
        [
            (java.to_owned(), 6, false),
            ("src/main/kotlin/shop/Cart.kt".to_owned(), 3, true),
        ]
    );
    // Each resolved through the receiver's declared type (#574).
    assert!(
        r.references
            .iter()
            .all(|r| r.confidence == ReferenceConfidence::Resolved)
    );
    assert!(r.approximate && !r.local && !r.truncated);

    // An unsaved call in an open buffer counts.
    let open = d.open("web/src/cart.ts").await;
    d.type_at_start(&open, "placeOrder(1);\n").await;
    let r = d
        .client
        .request::<sm::ReferencesAt>(ReferencesParams {
            at: d.at("web/src/cart.ts", 0, 2),
            limit: None,
        })
        .await
        .unwrap();
    assert_eq!(r.references.len(), 2, "{r:?}");
}

/// A file is analyzed once per version of its text (#574): the next click
/// reuses it, and an edit is seen at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn definitions_follow_edits_of_an_analyzed_file() {
    let (data, folder) = (tempfile::tempdir().unwrap(), project());
    let d = Daemon::start(data.path(), folder.path()).await;
    let java = "src/main/java/shop/CheckoutService.java";
    let total = |r: &sm::DefinitionResult| {
        r.definitions
            .iter()
            .map(|d| (d.path.clone(), d.range.start.line))
            .collect::<Vec<_>>()
    };
    let cart = vec![("src/main/kotlin/shop/Cart.kt".to_owned(), 3)];
    for _ in 0..2 {
        let r = d
            .client
            .request::<sm::DefinitionAt>(d.at(java, 6, 21))
            .await
            .unwrap();
        assert_eq!(total(&r), cart);
    }
    // A line typed above moves `cart.total()` down one.
    let open = d.open(java).await;
    d.type_at_start(&open, "\n").await;
    let r = d
        .client
        .request::<sm::DefinitionAt>(d.at(java, 7, 21))
        .await
        .unwrap();
    assert_eq!(total(&r), cart);
    assert!(r.resolved);
}

/// Budget (ADR 0043): a 200k-file repository is indexed in the background
/// without blocking anything. Ignored by default; run in release:
/// `cargo test --release -p coqod --lib symbols::tests::index_200k -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a benchmark: run in release with --ignored"]
async fn index_200k_files_in_the_background() {
    const FILES: usize = 200_000;
    let (data, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let made = Instant::now();
    for i in 0..FILES {
        let dir = folder
            .path()
            .join(format!("src/m{}/p{}", i % 50, (i / 50) % 40));
        if i < 2000 {
            fs::create_dir_all(&dir).unwrap();
        }
        let (name, text) = match i % 4 {
            0 => (
                format!("Service{i}.java"),
                format!(
                    "package p;\n\npublic class Service{i} {{\n    private int count;\n    public void handle{i}(int n) {{ count += n; }}\n    public int total() {{ return count; }}\n}}\n"
                ),
            ),
            1 => (
                format!("model{i}.kt"),
                format!(
                    "package p\n\ndata class Model{i}(val id: Long) {{\n    fun render{i}(): String {{\n        return id.toString()\n    }}\n}}\n"
                ),
            ),
            2 => (
                format!("view{i}.ts"),
                format!(
                    "export interface Props{i} {{ title: string }}\nexport function view{i}(p: Props{i}) {{ return p.title }}\nexport const LIMIT{i} = 5;\n"
                ),
            ),
            _ => (
                format!("store{i}.go"),
                format!(
                    "package p\n\ntype Store{i} struct {{ n int }}\n\nfunc (s *Store{i}) Load{i}() int {{ return s.n }}\n"
                ),
            ),
        };
        fs::write(dir.join(name), text).unwrap();
    }
    println!(
        "wrote {FILES} files in {:.1} s",
        made.elapsed().as_secs_f64()
    );

    let started = Instant::now();
    let d = Daemon::start_building(data.path(), folder.path()).await;
    // While it builds, other requests are not held up. A search waits for
    // the build, at most `SEARCH_WAIT` (#651), so its time here is mostly
    // that wait.
    let mut search_max = Duration::ZERO;
    let mut get_max = Duration::ZERO;
    let mut polls = 0;
    let ready = loop {
        let t = Instant::now();
        let r = d.search("handle1234").await;
        search_max = search_max.max(t.elapsed());
        let t = Instant::now();
        d.client
            .request::<wsm::Get>(wsm::WorkspaceParams {
                id: d.workspace.clone(),
            })
            .await
            .unwrap();
        get_max = get_max.max(t.elapsed());
        polls += 1;
        if !r.indexing {
            break started.elapsed();
        }
        assert!(
            started.elapsed() < Duration::from_secs(600),
            "indexed in time"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let r = d.search("handle").await;
    println!(
        "indexed {} files, {} symbols in {:.1} s ({:.0} files/s); \
         during the build ({polls} polls): search max {:.1} ms, workspace/get max {:.1} ms",
        r.files,
        r.indexed,
        ready.as_secs_f64(),
        r.files as f64 / ready.as_secs_f64(),
        search_max.as_secs_f64() * 1e3,
        get_max.as_secs_f64() * 1e3,
    );
    assert_eq!(r.files, FILES as u64);
    let mut warm = Duration::ZERO;
    for q in ["handle1234", "Svc", "render", "Store.Load", "zzz"] {
        let t = Instant::now();
        d.search(q).await;
        warm = warm.max(t.elapsed());
    }
    println!(
        "warm searches over {} symbols, through the socket: max {:.1} ms",
        r.indexed,
        warm.as_secs_f64() * 1e3
    );
    // A restart is warm: nothing is read again.
    d.client
        .request::<wsm::Close>(wsm::WorkspaceParams {
            id: d.workspace.clone(),
        })
        .await
        .unwrap();
    while d.symbols.following(&d.workspace) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    drop(d);
    let restarted = Instant::now();
    let d = Daemon::start_building(data.path(), folder.path()).await;
    assert!(
        d.symbols
            .wait_ready(&d.workspace, Duration::from_secs(600))
            .await
    );
    println!(
        "restart: ready in {:.1} s, {} files read again",
        restarted.elapsed().as_secs_f64(),
        d.symbols.parsed(&d.workspace)
    );
}
