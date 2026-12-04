// SPDX-License-Identifier: Apache-2.0

//! The change map (spike #798): changed symbols, their callers and their
//! callees, from the syntax tree and the index alone.

use std::collections::HashMap;
use std::sync::Arc;

use coqo_symbols::changemap::{
    ChangeMap, ChangedFile, Direction, Hunk, MapLimits, Role, change_map, neighbours,
};
use coqo_symbols::nav::IndexFiles;
use coqo_symbols::{FileKey, FileSymbols, Pos, Stamp, SymbolIndex, indexed_language};

fn map(files: &[(&str, &str)], changed: &[(&str, (u32, u32))]) -> ChangeMap {
    let mut index = SymbolIndex::new();
    let mut texts = HashMap::new();
    for (path, text) in files {
        let key = FileKey::new(0, *path);
        let lang = indexed_language(path).unwrap();
        index.insert(
            key.clone(),
            Stamp::default(),
            Arc::new(FileSymbols::extract(lang, text)),
        );
        texts.insert(key, (*text).to_owned());
    }
    let snapshot = index.snapshot();
    let listing = index.listing();
    let changed: Vec<ChangedFile> = changed
        .iter()
        .map(|(path, lines)| {
            let key = FileKey::new(0, *path);
            ChangedFile {
                text: texts[&key].clone(),
                key,
                hunks: vec![Hunk {
                    lines: *lines,
                    added: lines.1 - lines.0 + 1,
                    removed: 0,
                }],
            }
        })
        .collect();
    let read = |k: &FileKey| texts.get(k).cloned();
    change_map(
        &changed,
        &listing,
        &read,
        IndexFiles {
            snapshot: &snapshot,
            overlay: &[],
        },
        MapLimits::default(),
    )
}

/// `role name` per node and `from -> to` per edge, sorted.
fn describe(m: &ChangeMap) -> (Vec<String>, Vec<String>) {
    let mut nodes: Vec<String> = m
        .nodes
        .iter()
        .map(|n| format!("{:?} {}", n.role, n.name))
        .collect();
    nodes.sort();
    let mut edges: Vec<String> = m
        .edges
        .iter()
        .map(|e| format!("{} -> {}", m.nodes[e.from].name, m.nodes[e.to].name))
        .collect();
    edges.sort();
    (nodes, edges)
}

const CART: &str = "\
pub struct Cart { items: Vec<u32> }

impl Cart {
    pub fn total(&self) -> u32 {
        let base = sum(&self.items);
        apply_discount(base)
    }
}

fn sum(items: &[u32]) -> u32 {
    items.iter().sum()
}

fn apply_discount(v: u32) -> u32 {
    v
}
";

const CHECKOUT: &str = "\
use crate::cart::Cart;

pub fn checkout(cart: &Cart) -> u32 {
    cart.total()
}

pub fn unrelated() -> u32 {
    3
}
";

const OTHER: &str = "\
pub struct Invoice;

impl Invoice {
    pub fn sum(&self) -> u32 { 0 }
}
";

#[test]
fn a_changed_method_with_its_callers_and_callees() {
    // Lines 4-5 (0-based): inside `total`.
    let m = map(
        &[
            ("src/cart.rs", CART),
            ("src/checkout.rs", CHECKOUT),
            ("src/invoice.rs", OTHER),
        ],
        &[("src/cart.rs", (4, 5))],
    );
    let (nodes, edges) = describe(&m);
    assert_eq!(
        nodes,
        [
            "Callee apply_discount",
            "Callee sum",
            "Caller checkout",
            "Changed total",
        ],
        "{m:#?}"
    );
    assert_eq!(
        edges,
        [
            "checkout -> total",
            "total -> apply_discount",
            "total -> sum",
        ]
    );
    // The `sum` called is the free function, in the same file.
    let sum = m.nodes.iter().find(|n| n.name == "sum").unwrap();
    assert_eq!(&*sum.file.path, "src/cart.rs");
    let total = m.nodes.iter().find(|n| n.role == Role::Changed).unwrap();
    assert_eq!((total.added, total.removed), (2, 0));
}

#[test]
fn hunks_outside_every_definition_are_counted() {
    let m = map(
        &[("src/checkout.rs", CHECKOUT), ("src/cart.rs", CART)],
        &[("src/checkout.rs", (0, 0))],
    );
    assert!(m.nodes.is_empty(), "{m:#?}");
    assert_eq!(m.unmapped_hunks, 1);
}

#[test]
fn calls_between_changed_symbols_are_edges() {
    // `sum` and `apply_discount` both changed, and `total` too.
    let m = map(
        &[("src/cart.rs", CART), ("src/checkout.rs", CHECKOUT)],
        &[("src/cart.rs", (3, 15))],
    );
    let (nodes, edges) = describe(&m);
    assert!(nodes.contains(&"Changed sum".to_owned()), "{nodes:?}");
    assert!(nodes.contains(&"Changed total".to_owned()), "{nodes:?}");
    assert!(edges.contains(&"total -> sum".to_owned()), "{edges:?}");
    assert!(edges.contains(&"checkout -> total".to_owned()), "{edges:?}");
}

/// The map of a real repository's commit, printed with its timing (spike
/// #798). `COQO_MAP_REPO` (default: this repository) and `COQO_MAP_REV`
/// (default `HEAD`): the commit compared with its parent.
///
/// `cargo test --release -p coqo-symbols --test changemap -- --ignored --nocapture`
#[test]
#[ignore = "reads a real repository; a measurement, not a test"]
fn real_commit() {
    use std::process::Command;
    use std::time::Instant;
    let repo = std::env::var("COQO_MAP_REPO")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../..").to_owned());
    let rev = std::env::var("COQO_MAP_REV").unwrap_or_else(|_| "HEAD".to_owned());
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    // The index: every tracked file in an indexed language, at `rev`.
    let t0 = Instant::now();
    let mut index = SymbolIndex::new();
    let mut texts: HashMap<FileKey, String> = HashMap::new();
    for path in git(&["ls-tree", "-r", "--name-only", &rev]).lines() {
        let Some(lang) = indexed_language(path) else {
            continue;
        };
        let text = git(&["show", &format!("{rev}:{path}")]);
        let key = FileKey::new(0, path);
        index.insert(
            key.clone(),
            Stamp::default(),
            Arc::new(FileSymbols::extract(lang, &text)),
        );
        texts.insert(key, text);
    }
    let indexed = t0.elapsed();
    // The commit's hunks, in its own lines.
    let diff = git(&["diff", "-U0", &format!("{rev}~1"), &rev]);
    let mut changed: Vec<ChangedFile> = Vec::new();
    let mut current: Option<FileKey> = None;
    for line in diff.lines() {
        if let Some(p) = line.strip_prefix("+++ b/") {
            current = Some(FileKey::new(0, p));
        } else if line.starts_with("+++ ") {
            current = None;
        } else if let Some(h) = line.strip_prefix("@@ -")
            && let Some(key) = &current
            && let Some(text) = texts.get(key)
        {
            let mut parts = h.split(' ');
            let old = parts.next().unwrap();
            let new = parts.next().unwrap().trim_start_matches('+');
            let count = |s: &str| -> (u32, u32) {
                let mut it = s.split(',');
                let start = it.next().unwrap().parse().unwrap();
                let n = it.next().map_or(1, |n| n.parse().unwrap());
                (start, n)
            };
            let ((_, removed), (start, added)) = (count(old), count(new));
            let lines = if added == 0 {
                (start.saturating_sub(1), start)
            } else {
                (start - 1, start + added - 2)
            };
            let hunk = Hunk {
                lines,
                added,
                removed,
            };
            match changed.iter_mut().find(|c| c.key == *key) {
                Some(c) => c.hunks.push(hunk),
                None => changed.push(ChangedFile {
                    key: key.clone(),
                    text: text.clone(),
                    hunks: vec![hunk],
                }),
            }
        }
    }
    let snapshot = index.snapshot();
    let listing = index.listing();
    let read = |k: &FileKey| texts.get(k).cloned();
    let t1 = Instant::now();
    let m = change_map(
        &changed,
        &listing,
        &read,
        IndexFiles {
            snapshot: &snapshot,
            overlay: &[],
        },
        MapLimits {
            deadline: Some(Instant::now() + std::time::Duration::from_secs(20)),
            ..MapLimits::default()
        },
    );
    let mapped = t1.elapsed();
    println!(
        "{} files indexed in {indexed:?}; {} changed files; map in {mapped:?} ({} files searched)",
        texts.len(),
        changed.len(),
        m.files_searched
    );
    println!(
        "{} nodes, {} edges; unmapped hunks {}, more changed {}, ambiguous {}, truncated {}",
        m.nodes.len(),
        m.edges.len(),
        m.unmapped_hunks,
        m.more_changed,
        m.ambiguous_calls,
        m.truncated
    );
    for (i, n) in m.nodes.iter().enumerate() {
        println!(
            "  [{i}] {:?} {}::{} ({}:{}) +{} -{}{}",
            n.role,
            n.container.join("::"),
            n.name,
            n.file.path,
            n.lines.0 + 1,
            n.added,
            n.removed,
            if n.more_callers > 0 {
                format!(" (+{} callers)", n.more_callers)
            } else {
                String::new()
            }
        );
    }
    for e in &m.edges {
        println!(
            "  {} -> {} {:?} x{}",
            m.nodes[e.from].name, m.nodes[e.to].name, e.confidence, e.sites
        );
    }
}

/// `from -> to (confidence)` per edge, sorted.
fn links(m: &ChangeMap) -> Vec<String> {
    let mut edges: Vec<String> = m
        .edges
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {:?}",
                m.nodes[e.from].name, m.nodes[e.to].name, e.confidence
            )
        })
        .collect();
    edges.sort();
    edges
}

/// One small change per language: `total` changed, calling `sum` in its
/// own file and `round` from another, and called by `checkout` from a third
/// file. `lines`: `total`'s body lines (0-based).
fn per_language(files: &[(&str, &str)], changed: &str, lines: (u32, u32)) -> ChangeMap {
    let m = map(files, &[(changed, lines)]);
    eprintln!("{changed}: {:#?}\n{:#?}", describe(&m).0, links(&m));
    m
}

fn has(m: &ChangeMap, edge: &str) -> bool {
    links(m).iter().any(|l| l.starts_with(edge))
}

/// The three links every language should find: its caller, a call in its
/// own file, a call into another file.
fn assert_shop(m: &ChangeMap, total: &str, sum: &str, round: &str, checkout: &str) {
    assert!(has(m, &format!("{checkout} -> {total}")), "{:#?}", links(m));
    // A plain call in its own file is a fact in every language.
    assert!(
        has(m, &format!("{total} -> {sum} Certain")),
        "{:#?}",
        links(m)
    );
    assert!(has(m, &format!("{total} -> {round}")), "{:#?}", links(m));
}

#[test]
fn rust() {
    let m = per_language(
        &[
            (
                "src/cart.rs",
                "use crate::money::round;\n\npub fn total(items: &[u32]) -> u32 {\n    round(sum(items))\n}\n\nfn sum(items: &[u32]) -> u32 {\n    items.iter().sum()\n}\n",
            ),
            ("src/money.rs", "pub fn round(v: u32) -> u32 {\n    v\n}\n"),
            (
                "src/checkout.rs",
                "use crate::cart;\n\npub fn checkout(items: &[u32]) -> u32 {\n    cart::total(items)\n}\n",
            ),
        ],
        "src/cart.rs",
        (3, 3),
    );
    assert_shop(&m, "total", "sum", "round", "checkout");
}

#[test]
fn typescript() {
    let m = per_language(
        &[
            (
                "src/cart.ts",
                "import { round } from './money';\n\nexport function total(items: number[]): number {\n  return round(sum(items));\n}\n\nfunction sum(items: number[]): number {\n  return items.reduce((a, b) => a + b, 0);\n}\n",
            ),
            (
                "src/money.ts",
                "export function round(v: number): number {\n  return v;\n}\n",
            ),
            (
                "src/checkout.ts",
                "import { total } from './cart';\n\nexport function checkout(items: number[]): number {\n  return total(items);\n}\n",
            ),
        ],
        "src/cart.ts",
        (3, 3),
    );
    assert_shop(&m, "total", "sum", "round", "checkout");
}

#[test]
fn tsx() {
    let m = per_language(
        &[
            (
                "src/Cart.tsx",
                "import { round } from './money';\n\nexport function Total(props: { items: number[] }) {\n  return <span>{round(sum(props.items))}</span>;\n}\n\nfunction sum(items: number[]): number {\n  return items.reduce((a, b) => a + b, 0);\n}\n",
            ),
            (
                "src/money.ts",
                "export function round(v: number): number {\n  return v;\n}\n",
            ),
            (
                "src/Checkout.tsx",
                "import { Total } from './Cart';\n\nexport function Checkout() {\n  return <Total items={[1, 2]} />;\n}\n",
            ),
        ],
        "src/Cart.tsx",
        (3, 3),
    );
    assert_shop(&m, "Total", "sum", "round", "Checkout");
}

#[test]
fn javascript() {
    let m = per_language(
        &[
            (
                "src/cart.js",
                "import { round } from './money';\n\nexport function total(items) {\n  return round(sum(items));\n}\n\nfunction sum(items) {\n  return items.reduce((a, b) => a + b, 0);\n}\n",
            ),
            (
                "src/money.js",
                "export function round(v) {\n  return v;\n}\n",
            ),
            (
                "src/checkout.js",
                "import { total } from './cart';\n\nexport const checkout = (items) => {\n  return total(items);\n};\n",
            ),
        ],
        "src/cart.js",
        (3, 3),
    );
    assert_shop(&m, "total", "sum", "round", "checkout");
}

#[test]
fn java() {
    let m = per_language(
        &[
            (
                "src/main/java/shop/Cart.java",
                "package shop;\n\npublic class Cart {\n    public static int total(int[] items) {\n        return Money.round(sum(items));\n    }\n    static int sum(int[] items) {\n        int s = 0; for (int i : items) s += i; return s;\n    }\n}\n",
            ),
            (
                "src/main/java/shop/Money.java",
                "package shop;\n\npublic class Money {\n    public static int round(int v) { return v; }\n}\n",
            ),
            (
                "src/main/java/shop/Checkout.java",
                "package shop;\n\npublic class Checkout {\n    public int checkout(int[] items) { return Cart.total(items); }\n}\n",
            ),
        ],
        "src/main/java/shop/Cart.java",
        (4, 4),
    );
    assert_shop(&m, "total", "sum", "round", "checkout");
}

#[test]
fn kotlin() {
    let m = per_language(
        &[
            (
                "src/main/kotlin/shop/Cart.kt",
                "package shop\n\nobject Cart {\n    fun total(items: List<Int>): Int {\n        return Money.round(sum(items))\n    }\n    fun sum(items: List<Int>): Int = items.sum()\n}\n",
            ),
            (
                "src/main/kotlin/shop/Money.kt",
                "package shop\n\nobject Money {\n    fun round(v: Int): Int = v\n}\n",
            ),
            (
                "src/main/kotlin/shop/Checkout.kt",
                "package shop\n\nclass Checkout {\n    fun checkout(items: List<Int>): Int = Cart.total(items)\n}\n",
            ),
        ],
        "src/main/kotlin/shop/Cart.kt",
        (4, 4),
    );
    assert_shop(&m, "total", "sum", "round", "checkout");
}

#[test]
fn go() {
    let m = per_language(
        &[
            (
                "cart/cart.go",
                "package cart\n\nimport \"shop/money\"\n\nfunc Total(items []int) int {\n\treturn money.Round(sum(items))\n}\n\nfunc sum(items []int) int {\n\ts := 0\n\tfor _, i := range items {\n\t\ts += i\n\t}\n\treturn s\n}\n",
            ),
            (
                "money/money.go",
                "package money\n\nfunc Round(v int) int {\n\treturn v\n}\n",
            ),
            (
                "checkout/checkout.go",
                "package checkout\n\nimport \"shop/cart\"\n\nfunc Checkout(items []int) int {\n\treturn cart.Total(items)\n}\n",
            ),
        ],
        "cart/cart.go",
        (5, 5),
    );
    assert_shop(&m, "Total", "sum", "Round", "Checkout");
}

#[test]
fn php() {
    let m = per_language(
        &[
            (
                "src/Cart.php",
                "<?php\nnamespace Shop;\n\nclass Cart {\n    public function total(array $items): int {\n        return Money::round($this->sum($items));\n    }\n    private function sum(array $items): int {\n        return array_sum($items);\n    }\n}\n",
            ),
            (
                "src/Money.php",
                "<?php\nnamespace Shop;\n\nclass Money {\n    public static function round(int $v): int { return $v; }\n}\n",
            ),
            (
                "src/Checkout.php",
                "<?php\nnamespace Shop;\n\nclass Checkout {\n    public function checkout(Cart $cart, array $items): int {\n        return $cart->total($items);\n    }\n}\n",
            ),
        ],
        "src/Cart.php",
        (5, 5),
    );
    assert_shop(&m, "total", "sum", "round", "checkout");
}

/// One more layer: the callers or callees of any symbol.
fn layer(files: &[(&str, &str)], path: &str, word: &str, direction: Direction) -> Vec<String> {
    let mut index = SymbolIndex::new();
    let mut texts = HashMap::new();
    for (p, text) in files {
        let key = FileKey::new(0, *p);
        let lang = indexed_language(p).unwrap();
        index.insert(
            key.clone(),
            Stamp::default(),
            Arc::new(FileSymbols::extract(lang, text)),
        );
        texts.insert(key, (*text).to_owned());
    }
    let snapshot = index.snapshot();
    let listing = index.listing();
    let key = FileKey::new(0, path);
    let text = texts[&key].clone();
    let (line, col) = text
        .lines()
        .enumerate()
        .find_map(|(i, l)| l.find(&format!("fn {word}")).map(|c| (i, c + 3)))
        .unwrap();
    let read = |k: &FileKey| texts.get(k).cloned();
    let m = neighbours(
        &key,
        text.clone(),
        Pos::new(line as u32, col as u32),
        direction,
        &listing,
        &read,
        IndexFiles {
            snapshot: &snapshot,
            overlay: &[],
        },
        MapLimits::default(),
    );
    assert_eq!(
        m.nodes.first().map(|n| n.name.as_str()),
        Some(word),
        "{m:#?}"
    );
    links(&m)
}

#[test]
fn a_layer_of_callers_or_callees_of_any_symbol() {
    let files = [
        ("src/cart.rs", CART),
        ("src/checkout.rs", CHECKOUT),
        ("src/invoice.rs", OTHER),
    ];
    // `checkout` is not changed: what it calls, and who calls `total`.
    assert_eq!(
        layer(&files, "src/checkout.rs", "checkout", Direction::Callees),
        ["checkout -> Cart Likely", "checkout -> total Likely"]
    );
    assert_eq!(
        layer(&files, "src/cart.rs", "sum", Direction::Callers),
        ["total -> sum Certain"]
    );
}
