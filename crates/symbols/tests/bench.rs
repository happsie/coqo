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
