// SPDX-License-Identifier: Apache-2.0

//! Budgets (ADR 0043): a query answers in under 20 ms on 1M symbols.
//!
//! Ignored by default; run in release:
//! `cargo test --release -p coqo-symbols --test bench -- --ignored --nocapture`

use std::sync::Arc;
use std::time::{Duration, Instant};

use coqo_symbols::{FileKey, FileSymbols, FileSymbolsBuilder, Pos, SearchQuery, search};
use coqo_syntax::SymbolKind;

const WORDS: &[&str] = &[
    "order",
    "cart",
    "checkout",
    "service",
    "payment",
    "user",
    "account",
    "session",
    "token",
    "price",
    "total",
    "item",
    "invoice",
    "billing",
    "shipping",
    "address",
    "customer",
    "product",
    "catalog",
    "search",
    "index",
    "query",
    "result",
    "handler",
    "controller",
    "repository",
    "factory",
    "builder",
    "manager",
    "provider",
    "config",
    "settings",
    "event",
    "listener",
    "message",
    "queue",
    "worker",
    "task",
    "job",
    "schedule",
    "report",
    "export",
    "import",
    "parser",
    "reader",
    "writer",
    "stream",
    "buffer",
    "cache",
    "store",
    "state",
    "view",
    "model",
    "render",
    "update",
    "create",
    "delete",
    "find",
    "load",
    "save",
    "place",
    "cancel",
    "refund",
    "validate",
    "format",
    "convert",
    "compute",
    "apply",
    "resolve",
    "register",
];

/// A deterministic pseudo-random sequence.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 as usize
    }

    fn word(&mut self) -> &'static str {
        WORDS[self.next() % WORDS.len()]
    }
}

fn camel(words: &[&str], upper_first: bool) -> String {
    let mut s = String::new();
    for (i, w) in words.iter().enumerate() {
        let mut c = w.chars();
        let first = c.next().unwrap();
        if i > 0 || upper_first {
            s.extend(first.to_uppercase());
        } else {
            s.push(first);
        }
        s.extend(c);
    }
    s
}

/// `files` files of a class with `per_file - 1` members each.
fn corpus(files: usize, per_file: usize) -> Vec<(FileKey, Arc<FileSymbols>)> {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    (0..files)
        .map(|f| {
            let class = camel(&[rng.word(), rng.word()], true);
            let mut b = FileSymbolsBuilder::new("java");
            b.push(
                &class,
                SymbolKind::Class,
                [],
                Pos::new(0, 13),
                Pos::new(0, 20),
                (0, 99),
            );
            for i in 1..per_file {
                let n = 1 + rng.next() % 3;
                let words: Vec<&str> = (0..n).map(|_| rng.word()).collect();
                let kind = if i % 4 == 0 {
                    SymbolKind::Field
                } else {
                    SymbolKind::Method
                };
                b.push(
                    &camel(&words, false),
                    kind,
                    [class.as_str()],
                    Pos::new(i as u32, 4),
                    Pos::new(i as u32, 12),
                    (i as u32, i as u32 + 3),
                );
            }
            (
                FileKey::new(0, format!("src/main/java/p{}/{class}{f}.java", f % 97)),
                Arc::new(b.finish()),
            )
        })
        .collect()
}

fn time(f: impl Fn()) -> (Duration, Duration) {
    f(); // warm up
    let mut runs: Vec<Duration> = (0..9)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed()
        })
        .collect();
    runs.sort();
    (runs[runs.len() / 2], runs[runs.len() - 1])
}

#[test]
#[ignore = "a benchmark: run in release with --ignored"]
fn query_one_million_symbols() {
    let snapshot = corpus(50_000, 20);
    let total: usize = snapshot.iter().map(|(_, f)| f.len()).sum();
    assert_eq!(total, 1_000_000);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    println!("1M symbols in 50k files, {threads} threads available");
    let mut worst = Duration::ZERO;
    for q in [
        "p",
        "cs",
        "place",
        "placeOrder",
        "CheckoutServ",
        "Checkout.place",
        "ordcarhan",
        "zzzq",
    ] {
        let (median, max) = time(|| {
            let out = search(&snapshot, &[], &SearchQuery::new(q, 60));
            assert!(out.searched == total);
        });
        let out = search(&snapshot, &[], &SearchQuery::new(q, 60));
        println!(
            "{q:>16}: median {:>6.2} ms, max {:>6.2} ms, {} matches",
            median.as_secs_f64() * 1e3,
            max.as_secs_f64() * 1e3,
            out.total
        );
        worst = worst.max(median);
    }
    assert!(
        cfg!(debug_assertions) || worst < Duration::from_millis(20),
        "the slowest query took {worst:?}"
    );
}

/// The Java and Kotlin files under `dir`, without build output.
fn jvm_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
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

/// Go to definition through the resolver (#574) on the calls, member
/// accesses and type references of a Java/Kotlin project: the parse of the
/// file and the resolution, as the daemon does per request. Budget: 20 ms
/// at p95.
///
/// `COQO_BENCH_PROJECT` picks the project (default: the checkout-service
/// fixture); `COQO_BENCH_SITES` how many sites (default 2000).
#[test]
#[ignore = "a benchmark: run in release with --ignored"]
fn resolve_definitions_in_a_project() {
    use coqo_symbols::nav::{Analyzed, definition_at, definition_in};
    use coqo_symbols::{Stamp, SymbolIndex, indexed_language};
    use coqo_syntax::Document;
    let root = std::env::var_os("COQO_BENCH_PROJECT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/checkout-service")
        });
    let want: usize = std::env::var("COQO_BENCH_SITES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2000);
    let mut files = Vec::new();
    jvm_files(&root, &mut files);
    let mut index = SymbolIndex::new();
    let mut texts = Vec::new();
    let t = Instant::now();
    for f in &files {
        let rel = f
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let text = std::fs::read_to_string(f).unwrap();
        let lang = indexed_language(&rel).unwrap();
        index.insert(
            FileKey::new(0, rel.as_str()),
            Stamp::default(),
            Arc::new(FileSymbols::extract(lang, &text)),
        );
        texts.push((rel, text));
    }
    println!(
        "{} files, {} definitions, indexed in {:.0} ms",
        index.files(),
        index.symbols(),
        t.elapsed().as_secs_f64() * 1e3
    );
    let snapshot = index.snapshot();
    // Sites: identifiers after a `.` or called, and type names.
    let mut sites: Vec<(usize, usize)> = Vec::new();
    for (i, (rel, text)) in texts.iter().enumerate() {
        let doc = Document::new(indexed_language(rel).unwrap(), text.as_str());
        let mut stack = vec![doc.tree().root_node()];
        while let Some(n) = stack.pop() {
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
            let kind = n.kind();
            if n.child_count() == 0
                && (kind == "type_identifier"
                    || (kind.ends_with("identifier")
                        && n.parent().is_some_and(|p| {
                            matches!(
                                p.kind(),
                                "method_invocation" | "field_access" | "navigation_suffix"
                            )
                        })))
            {
                sites.push((i, n.start_byte()));
            }
        }
    }
    // A deterministic spread over the project.
    let step = (sites.len() / want.max(1)).max(1);
    let sites: Vec<_> = sites.into_iter().step_by(step).take(want).collect();
    // The first request in a file parses and analyzes it; the daemon keeps
    // that per version of the text, so the next ones only resolve.
    let mut analyzed: std::collections::HashMap<usize, Analyzed> = Default::default();
    let (mut first, mut warm, mut cold) = (Vec::new(), Vec::new(), Vec::new());
    for (i, offset) in &sites {
        let (rel, text) = &texts[*i];
        let key = FileKey::new(0, rel.as_str());
        let t0 = Instant::now();
        let doc = Document::new(indexed_language(rel).unwrap(), text.as_str());
        let out = definition_at(&doc, &key, *offset, &snapshot, &[], 20);
        cold.push(t0.elapsed());
        std::hint::black_box(out);
        if !analyzed.contains_key(i) {
            let t0 = Instant::now();
            let a = Analyzed::new(Document::new(indexed_language(rel).unwrap(), text.as_str()));
            let out = definition_in(&a, &key, *offset, &snapshot, &[], 20);
            first.push(t0.elapsed());
            std::hint::black_box(out);
            analyzed.insert(*i, a);
        }
        let t0 = Instant::now();
        let out = definition_in(&analyzed[i], &key, *offset, &snapshot, &[], 20);
        warm.push(t0.elapsed());
        std::hint::black_box(out);
    }
    let report = |what: &str, v: &mut Vec<Duration>| {
        v.sort();
        let q = |p: f64| v[((v.len() - 1) as f64 * p) as usize].as_secs_f64() * 1e3;
        println!(
            "{what:>10}: p50 {:6.2} ms, p95 {:6.2} ms, p99 {:6.2} ms, max {:6.2} ms",
            q(0.5),
            q(0.95),
            q(0.99),
            q(1.0)
        );
        q(0.95)
    };
    println!("{} sites in {} files", sites.len(), analyzed.len());
    report("no cache", &mut cold);
    report("1st in file", &mut first);
    let p95 = report("warm", &mut warm);
    assert!(
        cfg!(debug_assertions) || p95 < 20.0,
        "go to definition took {p95:.1} ms at p95"
    );
}
