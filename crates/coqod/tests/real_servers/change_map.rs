// SPDX-License-Identifier: Apache-2.0

//! The code graph with a real language server (#1264), one case per
//! language: a call through a typed receiver that the symbol index misses.
//! A real `coqod` opens a small project; with the language off, the map of
//! the called method has no such caller; once the bolt turns it on and its
//! row is ready, the same map has it, certain, from the language server.
//!
//! Opt-in like the smoke suite (`COQO_REAL_SERVERS=1`, `--ignored`). Each
//! test prints one `GRAPH <server> ...` line for the PR.

use std::path::Path;
use std::time::Instant;

use coqo_protocol::methods::symbols::{
    self as sm, ChangeMapResult, LinkSource, LinksFrom, NamedMapParams, ServerReadiness, SymbolName,
};

use super::{Running, enabled, launch, turn_on};

/// One language's case.
struct GraphCase {
    server: &'static str,
    /// `intellisense.<language>.server`, for a language with several.
    choose: Option<(&'static str, &'static str)>,
    /// `lsp.<server>.command`: a server Coqo doesn't install.
    command: Option<String>,
    /// The project's files.
    files: &'static [(&'static str, &'static str)],
    /// The file whose language is turned on.
    ext: &'static str,
    /// The method called through a typed receiver: its file, container and
    /// name.
    target: (&'static str, &'static str, &'static str),
    /// The caller the index misses and the server must add.
    caller: &'static str,
}

async fn named(r: &Running, target: (&str, &str, &str)) -> ChangeMapResult {
    let (path, container, name) = target;
    r.client
        .request::<sm::NamedMap>(NamedMapParams {
            workspace: r.ws.clone(),
            symbols: vec![SymbolName {
                root: r.root,
                path: path.into(),
                name: name.into(),
                container: vec![container.into()],
                kinds: Vec::new(),
                line: None,
            }],
        })
        .await
        .unwrap()
        .map
}

/// The edges into node 0 (the target): caller name, confidence, source.
fn callers(m: &ChangeMapResult) -> Vec<(String, sm::EdgeConfidence, LinkSource)> {
    m.edges
        .iter()
        .filter(|e| e.to == 0)
        .map(|e| {
            (
                m.nodes[e.from as usize].name.clone(),
                e.confidence,
                e.source,
            )
        })
        .collect()
}

async fn graph(case: GraphCase) {
    if !enabled() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    for (path, text) in case.files {
        let file = project.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let mut settings = String::new();
    if let Some((language, server)) = case.choose {
        settings.push_str(&format!("{language}.server = \"{server}\"\n"));
    }
    if let Some(command) = &case.command {
        settings.push_str(&format!(
            "\n[lsp.{}]\ncommand = \"{command}\"\n",
            case.server
        ));
    }
    let r = launch(case.server, Path::new(&project), false, &settings).await;
    // The index alone: a map made while it is still built may miss more.
    let before = loop {
        let m = named(&r, case.target).await;
        if !m.indexing {
            break m;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    assert_eq!(
        before.nodes.first().map(|n| n.name.as_str()),
        Some(case.target.2),
        "{before:#?}"
    );
    let missed = !callers(&before).iter().any(|(n, ..)| n == case.caller);
    assert!(
        before
            .sources
            .iter()
            .all(|s| s.used == LinksFrom::Index && s.server != ServerReadiness::Ready),
        "{:?}",
        before.sources
    );
    let (_, ready_after) = turn_on(&r, case.ext).await;
    let t0 = Instant::now();
    let after = named(&r, case.target).await;
    let took = t0.elapsed();
    let found = callers(&after);
    let source = after.sources.first().cloned();
    println!(
        "GRAPH {} ready in {:.1}s; map in {:.2}s; index alone: {:?}; with the server: {:?}; sources {:?}",
        case.server,
        ready_after.as_secs_f64(),
        took.as_secs_f64(),
        callers(&before),
        found,
        after.sources,
    );
    assert!(
        missed,
        "the index already finds {}: {before:#?}",
        case.caller
    );
    assert!(
        found.iter().any(|(n, c, s)| n == case.caller
            && *c == sm::EdgeConfidence::Certain
            && matches!(s, LinkSource::Server | LinkSource::Both)),
        "{} not added by the server: {after:#?}",
        case.caller
    );
    assert_eq!(
        source.map(|s| (s.server, s.used)),
        Some((ServerReadiness::Ready, LinksFrom::IndexAndServer))
    );
    drop(r);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn graph_rust_analyzer() {
    graph(GraphCase {
        server: "rust-analyzer",
        choose: None,
        command: None,
        files: &[
            (
                "Cargo.toml",
                "[package]\nname = \"graph\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
            ),
            ("src/lib.rs", "pub mod app;\npub mod other;\npub mod router;\n"),
            (
                "src/router.rs",
                "pub struct Router;\n\nimpl Router {\n    pub fn route(&self) -> u32 {\n        1\n    }\n}\n",
            ),
            (
                "src/other.rs",
                "pub struct Other;\n\nimpl Other {\n    pub fn route(&self) -> u32 {\n        2\n    }\n}\n",
            ),
            (
                "src/app.rs",
                "use crate::router::Router;\n\npub fn serve(r: &Router) -> u32 {\n    r.route()\n}\n",
            ),
        ],
        ext: "rs",
        target: ("src/router.rs", "Router", "route"),
        caller: "serve",
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn graph_vtsls() {
    graph(GraphCase {
        server: "vtsls",
        choose: None,
        command: None,
        files: &[
            (
                "package.json",
                "{\n  \"name\": \"graph\",\n  \"private\": true\n}\n",
            ),
            (
                "tsconfig.json",
                "{\n  \"compilerOptions\": {\"strict\": true, \"target\": \"es2020\"},\n  \"include\": [\"src\"]\n}\n",
            ),
            (
                "src/service.ts",
                "export class Service {\n  run(): number {\n    return 1;\n  }\n}\n\nexport class Other {\n  run(): number {\n    return 2;\n  }\n}\n",
            ),
            (
                "src/app.ts",
                "import { Service } from \"./service\";\n\nexport class App {\n  constructor(private svc: Service) {}\n\n  start(): number {\n    return this.svc.run();\n  }\n}\n",
            ),
        ],
        ext: "ts",
        target: ("src/service.ts", "Service", "run"),
        caller: "start",
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn graph_jdtls() {
    graph(GraphCase {
        server: "jdtls",
        choose: Some(("java", "jdtls")),
        command: None,
        files: &[
            (
                "pom.xml",
                "<project xmlns=\"http://maven.apache.org/POM/4.0.0\">\n  <modelVersion>4.0.0</modelVersion>\n  <groupId>demo</groupId>\n  <artifactId>graph</artifactId>\n  <version>1</version>\n  <properties>\n    <maven.compiler.release>17</maven.compiler.release>\n  </properties>\n</project>\n",
            ),
            (
                "src/main/java/demo/Ledger.java",
                "package demo;\n\npublic class Ledger {\n    public int post(int cents) {\n        return cents;\n    }\n}\n",
            ),
            (
                "src/main/java/demo/Journal.java",
                "package demo;\n\npublic class Journal {\n    public int post(int cents) {\n        return -cents;\n    }\n}\n",
            ),
            // Through a lambda's parameter, whose type only inference
            // knows: `ledgers.stream().mapToInt(l -> l.post(cents))`.
            (
                "src/main/java/demo/Refunds.java",
                "package demo;\n\nimport java.util.List;\n\npublic class Refunds {\n    public int refund(List<Ledger> ledgers, int cents) {\n        return ledgers.stream().mapToInt(l -> l.post(cents)).sum();\n    }\n}\n",
            ),
        ],
        ext: "java",
        target: ("src/main/java/demo/Ledger.java", "Ledger", "post"),
        caller: "refund",
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn graph_gopls() {
    graph(GraphCase {
        server: "gopls",
        choose: None,
        command: None,
        files: &[
            ("go.mod", "module graph\n\ngo 1.21\n"),
            (
                "store/store.go",
                "package store\n\ntype Orders struct{}\n\nfunc (o *Orders) Get(id int) int {\n\treturn id\n}\n\ntype Carts struct{}\n\nfunc (c *Carts) Get(id int) int {\n\treturn -id\n}\n",
            ),
            // Through a struct field's type: `s.orders.Get(id)`.
            (
                "api/api.go",
                "package api\n\nimport \"graph/store\"\n\ntype Server struct {\n\torders *store.Orders\n}\n\nfunc (s *Server) Show(id int) int {\n\treturn s.orders.Get(id)\n}\n",
            ),
        ],
        ext: "go",
        target: ("store/store.go", "Orders", "Get"),
        caller: "Show",
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn graph_phpactor() {
    graph(GraphCase {
        server: "phpactor",
        choose: None,
        command: None,
        ..php_case()
    })
    .await;
}

/// PHP on Intelephense, which Coqo never downloads: `npm i intelephense`
/// in a scratch folder and set `COQO_CHECKLIST_INTELEPHENSE` to its binary.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 and COQO_CHECKLIST_INTELEPHENSE (see docs/testing.md)"]
async fn graph_intelephense() {
    let Some(bin) = std::env::var_os("COQO_CHECKLIST_INTELEPHENSE") else {
        eprintln!("skipped: set COQO_CHECKLIST_INTELEPHENSE=<path to intelephense>");
        return;
    };
    graph(GraphCase {
        server: "intelephense",
        choose: Some(("php", "intelephense")),
        command: Some(bin.to_string_lossy().into_owned()),
        ..php_case()
    })
    .await;
}

/// `$this->pages->findVisible()` through a constructor-promoted property,
/// as BookStack's `findVisibleByIdOrFail`.
fn php_case() -> GraphCase {
    GraphCase {
        server: "",
        choose: None,
        command: None,
        files: &[
            (
                "composer.json",
                "{\n  \"autoload\": {\"psr-4\": {\"App\\\\\": \"src/\"}}\n}\n",
            ),
            (
                "src/PageQueries.php",
                "<?php\n\nnamespace App;\n\nclass PageQueries\n{\n    public function findVisible(int $id): int\n    {\n        return $id;\n    }\n}\n",
            ),
            (
                "src/BookQueries.php",
                "<?php\n\nnamespace App;\n\nclass BookQueries\n{\n    public function findVisible(int $id): int\n    {\n        return -$id;\n    }\n}\n",
            ),
            // A constructor-promoted property: `$this->pages->findVisible()`.
            (
                "src/PageController.php",
                "<?php\n\nnamespace App;\n\nclass PageController\n{\n    public function __construct(private PageQueries $pages)\n    {\n    }\n\n    public function show(int $id): int\n    {\n        return $this->pages->findVisible($id);\n    }\n}\n",
            ),
        ],
        ext: "php",
        target: ("src/PageQueries.php", "PageQueries", "findVisible"),
        caller: "show",
    }
}
