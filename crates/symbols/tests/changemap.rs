// SPDX-License-Identifier: Apache-2.0

//! The change map (spike #798): changed symbols, their callers and their
//! callees, from the syntax tree and the index alone.

use std::collections::HashMap;
use std::sync::Arc;

use coqo_symbols::changemap::{
    ChangeMap, ChangedFile, Direction, Hunk, MapLimits, Named, NamedMap, Role, ServerAnswer,
    ServerSite, SiteKind, SymbolName, change_map, merge_server, named_map, neighbours,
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
///
/// The same symbols named instead (path and name only, #1258) give the
/// same map: the same nodes and the same links, each as sure.
fn per_language(files: &[(&str, &str)], changed: &str, lines: (u32, u32)) -> ChangeMap {
    let m = map(files, &[(changed, lines)]);
    eprintln!("{changed}: {:#?}\n{:#?}", describe(&m).0, links(&m));
    let names: Vec<SymbolName> = m
        .nodes
        .iter()
        .filter(|n| n.role == Role::Changed)
        .map(|n| SymbolName {
            file: n.file.clone(),
            name: n.name.clone(),
            container: Vec::new(),
            kinds: Vec::new(),
            line: None,
        })
        .collect();
    assert!(!names.is_empty(), "{m:#?}");
    let named = named(files, &names, MapLimits::default());
    assert!(
        named.names.iter().all(|n| matches!(n, Named::Mapped(_))),
        "{:#?}",
        named.names
    );
    assert_eq!(describe(&named.map), describe(&m), "{changed}");
    assert_eq!(links(&named.map), links(&m), "{changed}");
    assert_eq!(named.map.ambiguous_calls, m.ambiguous_calls, "{changed}");
    m
}

/// The map of `names` over `files`.
fn named(files: &[(&str, &str)], names: &[SymbolName], limits: MapLimits) -> NamedMap {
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
    let read = |k: &FileKey| texts.get(k).cloned();
    named_map(
        names,
        &listing,
        &read,
        IndexFiles {
            snapshot: &snapshot,
            overlay: &[],
        },
        limits,
    )
}

/// `name` in `path`, narrowed by nothing.
fn name(path: &str, name: &str) -> SymbolName {
    SymbolName {
        file: FileKey::new(0, path),
        name: name.to_owned(),
        container: Vec::new(),
        kinds: Vec::new(),
        line: None,
    }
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

// Rust's scoping rules (#1260): each test is a minimal reproduction of a
// wrong or missing link measured on open-source Rust code.

/// One layer around the definition named `word` on the first line of
/// `path` that holds `marker`.
fn rust_layer(
    files: &[(&str, &str)],
    path: &str,
    marker: &str,
    word: &str,
    direction: Direction,
) -> ChangeMap {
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
        .find(|(_, l)| l.contains(marker))
        .map(|(i, l)| {
            let from = l.find(marker).unwrap();
            (i, from + l[from..].find(word).unwrap())
        })
        .unwrap_or_else(|| panic!("{marker} not in {path}"));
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
    m
}

/// `path:line:name -> path:line:name confidence` per edge, sorted (lines
/// 1-based).
fn rust_links(m: &ChangeMap) -> Vec<String> {
    let at = |i: usize| {
        let n = &m.nodes[i];
        format!("{}:{}:{}", n.file.path, n.start.line + 1, n.name)
    };
    let mut edges: Vec<String> = m
        .edges
        .iter()
        .map(|e| format!("{} -> {} {:?}", at(e.from), at(e.to), e.confidence))
        .collect();
    edges.sort();
    edges
}

const ROUTE_RS: &str = "\
use crate::service::Service;

pub struct Route<E = Infallible>(Box<E>);

impl<E> Route<E> {
    pub(crate) fn new<T>(svc: T) -> Self
    where
        T: Service<Request, Error = E>,
    {
        Self(Box::new(svc))
    }

    pub fn boxed(self) -> Self {
        Self::new(self.0)
    }
}

impl<E> Service<Request> for Route<E> {
    type Error = E;
}
";

const ROUTER_RS: &str = "\
use crate::route::Route;

pub struct Router;

impl Router {
    pub fn new() -> Self {
        Router
    }

    pub fn route(self, svc: u32) -> Self {
        let _r = Route::new(svc);
        self
    }
}
";

const OTHER_NEW_RS: &str = "\
pub struct Other;

impl Other {
    pub fn new() -> Self {
        Other
    }
}

fn unrelated() -> Other {
    Other::new()
}
";

#[test]
fn rust_a_generic_types_associated_function_finds_its_callers() {
    let files = [
        ("src/route.rs", ROUTE_RS),
        ("src/router.rs", ROUTER_RS),
        ("src/other.rs", OTHER_NEW_RS),
    ];
    let m = rust_layer(&files, "src/route.rs", "fn new", "new", Direction::Callers);
    assert_eq!(
        rust_links(&m),
        [
            "src/route.rs:13:boxed -> src/route.rs:6:new Certain",
            "src/router.rs:10:route -> src/route.rs:6:new Likely",
        ]
    );
    // `Route::new` in `route` is that `new`, not the file's own.
    let m = rust_layer(
        &files,
        "src/router.rs",
        "fn route",
        "route",
        Direction::Callees,
    );
    let links = rust_links(&m);
    assert!(
        links.contains(&"src/router.rs:10:route -> src/route.rs:6:new Likely".to_owned()),
        "{links:#?}"
    );
    assert!(
        !links.iter().any(|l| l.contains("src/router.rs:6:new")),
        "{links:#?}"
    );
    // Hundreds of other `new` calls (more than a search reads) don't hide
    // them: only `Route::new` and `Self::new` are searched.
    let noise = format!(
        "use crate::route::Route;\n\npub fn noise() {{\n{}}}\n",
        "    Other::new();\n".repeat(500)
    );
    let files = [
        ("src/a_noise.rs", noise.as_str()),
        ("src/b_noise.rs", noise.as_str()),
        ("src/route.rs", ROUTE_RS),
        ("src/router.rs", ROUTER_RS),
        ("src/other.rs", OTHER_NEW_RS),
    ];
    let m = rust_layer(&files, "src/route.rs", "fn new", "new", Direction::Callers);
    assert_eq!(rust_links(&m).len(), 2, "{:#?}", rust_links(&m));
}

#[test]
fn rust_an_associated_type_is_never_a_bare_type_name() {
    // `Route::new` names `Error` in `Error = E`: the trait's associated
    // type, not `Route`'s `type Error`.
    let files = [("src/route.rs", ROUTE_RS)];
    let m = rust_layer(&files, "src/route.rs", "fn new", "new", Direction::Callees);
    assert!(
        !rust_links(&m).iter().any(|l| l.contains(":Error")),
        "{:#?}",
        rust_links(&m)
    );
    // `Next::run` returns `impl Future<Output = Response>`: none of them is
    // an associated type of this file's impls.
    let from_fn = "\
pub struct Next;

impl Next {
    pub fn run(self, req: Request) -> impl Future<Output = Response> {
        async move { todo() }
    }
}

impl Service<Request> for Next {
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Response>>>;
}

pub struct ResponseFuture;

impl Future for ResponseFuture {
    type Output = Response;
}

fn todo() -> Response {
    unimplemented!()
}
";
    let m = rust_layer(
        &[("src/from_fn.rs", from_fn)],
        "src/from_fn.rs",
        "fn run",
        "run",
        Direction::Callees,
    );
    assert_eq!(
        rust_links(&m),
        ["src/from_fn.rs:4:run -> src/from_fn.rs:20:todo Certain"]
    );
}

#[test]
fn rust_self_names_the_associated_type_of_its_own_impl() {
    // Two impls in one file, each with its `type Future`: `Self::Future`
    // is the one of the block it is written in.
    let readiness = "\
struct ReadyCheck;

impl Service<Request> for ReadyCheck {
    type Future = Ready;

    fn call(&mut self, req: Request) -> Self::Future {
        ready()
    }
}

struct Ok200;

impl Service<Request> for Ok200 {
    type Future = Ready;

    fn call(&mut self, req: Request) -> Self::Future {
        ready()
    }
}

fn ready() -> Ready {
    Ready
}
";
    let files = [("src/readiness.rs", readiness)];
    let m = rust_layer(
        &files,
        "src/readiness.rs",
        "fn call",
        "call",
        Direction::Callees,
    );
    let links = rust_links(&m);
    assert!(
        links.contains(&"src/readiness.rs:6:call -> src/readiness.rs:4:Future Certain".to_owned()),
        "{links:#?}"
    );
    assert!(
        !links.iter().any(|l| l.contains(":14:Future")),
        "{links:#?}"
    );
    // In a trait, `Self::Future` is the trait's own (not indexed), never an
    // implementor's; nor is `T::Rejection` of a generic `T` anyone's.
    let handler = "\
pub trait Handler<T>: Sized {
    type Future;
    fn call(self, req: Request) -> Self::Future;
}

impl<F> Handler<()> for F {
    type Future = Ready;
    fn call(self, req: Request) -> Self::Future {
        Ready
    }
}

pub struct Rejecting;

impl FromRequestParts for Rejecting {
    type Rejection = String;
}

pub fn from_request<T: FromRequestParts>(req: Request) -> Result<T, T::Rejection> {
    todo!()
}
";
    let files = [("src/handler.rs", handler)];
    let m = rust_layer(
        &files,
        "src/handler.rs",
        "fn call(self, req: Request) -> Self::Future;",
        "call",
        Direction::Callees,
    );
    assert!(m.edges.is_empty(), "{:#?}", rust_links(&m));
    let m = rust_layer(
        &files,
        "src/handler.rs",
        "pub fn from_request",
        "from_request",
        Direction::Callees,
    );
    assert!(m.edges.is_empty(), "{:#?}", rust_links(&m));
}

const PARSER_RS: &str = "\
pub fn parse(format: &str) -> Vec<u8> {
    format.bytes().collect()
}
";

const STRING_FORMATTER_RS: &str = "\
use super::parser::parse;

pub struct StringFormatter<'a> {
    format: Vec<u8>,
    text: &'a str,
}

impl<'a> StringFormatter<'a> {
    pub fn new(format: &'a str) -> Self {
        let format = parse(format);
        Self { format, text: \"\" }
    }

    pub fn parse(&self) -> Vec<u8> {
        self.format.clone()
    }
}
";

#[test]
fn rust_a_bare_call_is_never_a_method() {
    let files = [
        ("src/formatter/parser.rs", PARSER_RS),
        ("src/formatter/string_formatter.rs", STRING_FORMATTER_RS),
    ];
    let m = rust_layer(
        &files,
        "src/formatter/string_formatter.rs",
        "fn new",
        "new",
        Direction::Callees,
    );
    assert_eq!(
        rust_links(&m),
        ["src/formatter/string_formatter.rs:9:new -> src/formatter/parser.rs:1:parse Likely"]
    );
}

const DIRECTORY_RS: &str = "\
pub fn truncate(dir: &str, length: usize) -> Option<String> {
    Some(dir.chars().take(length).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorter() {
        assert_eq!(truncate(\"a\", 1), Some(\"a\".into()));
    }
}
";

const CONDA_RS: &str = "\
use super::utils::directory::truncate;

pub fn module(env: &str) -> Option<String> {
    let env = truncate(env, 1).unwrap_or_default();
    if env.is_empty() {
        return None;
    }
    Some(env)
}

#[cfg(test)]
mod tests {
    #[test]
    fn truncate() {
        assert!(super::module(\"x\").is_some());
    }
}
";

const DIRENV_RS: &str = "\
pub enum DirenvState {
    Allowed,
}

impl std::str::FromStr for DirenvState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Err(s.to_owned())
    }
}
";

#[test]
fn rust_an_explicit_use_wins_over_an_item_of_a_nested_module() {
    let files = [
        ("src/modules/utils/directory.rs", DIRECTORY_RS),
        ("src/modules/conda.rs", CONDA_RS),
        ("src/modules/direnv.rs", DIRENV_RS),
    ];
    // The `truncate` called is the imported one, not the test of that
    // name; `Some` is the prelude's, and `Err` no sibling file's.
    let m = rust_layer(
        &files,
        "src/modules/conda.rs",
        "pub fn module",
        "module",
        Direction::Callees,
    );
    assert_eq!(
        rust_links(&m),
        ["src/modules/conda.rs:3:module -> src/modules/utils/directory.rs:1:truncate Likely"]
    );
    // The test calls `module` through `super::`: in the same file.
    let m = rust_layer(
        &files,
        "src/modules/conda.rs",
        "pub fn module",
        "module",
        Direction::Callers,
    );
    assert_eq!(
        rust_links(&m),
        ["src/modules/conda.rs:14:truncate -> src/modules/conda.rs:3:module Certain"]
    );
    // `Err(…)` in a sibling file is the prelude's.
    let m = rust_layer(
        &[
            ("src/modules/direnv.rs", DIRENV_RS),
            (
                "src/modules/conda.rs",
                "pub fn check(s: &str) -> Result<(), String> {\n    Err(s.to_owned())\n}\n",
            ),
        ],
        "src/modules/conda.rs",
        "pub fn check",
        "check",
        Direction::Callees,
    );
    assert!(m.edges.is_empty(), "{:#?}", rust_links(&m));
}

#[test]
fn rust_functions_of_an_inline_test_module_are_tests() {
    let files = [
        ("src/modules/utils/directory.rs", DIRECTORY_RS),
        ("src/modules/conda.rs", CONDA_RS),
    ];
    let m = rust_layer(
        &files,
        "src/modules/utils/directory.rs",
        "pub fn truncate",
        "truncate",
        Direction::Callers,
    );
    assert_eq!(
        rust_links(&m),
        [
            "src/modules/conda.rs:3:module -> src/modules/utils/directory.rs:1:truncate Likely",
            "src/modules/utils/directory.rs:10:shorter -> src/modules/utils/directory.rs:1:truncate Certain",
        ]
    );
    let shorter = m.nodes.iter().find(|n| n.name == "shorter").unwrap();
    assert!(shorter.test, "{shorter:#?}");
    let module = m.nodes.iter().find(|n| n.name == "module").unwrap();
    assert!(!module.test, "{module:#?}");
}

const METHOD_ROUTING_RS: &str = "\
pub struct MethodRouter;

impl MethodRouter {
    pub(crate) fn call_with_state(&self, req: u32) -> u32 {
        macro_rules! call {
            ($req:expr) => {
                handle($req)
            };
        }
        call!(req)
    }
}

fn handle(req: u32) -> u32 {
    req
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_is_routed() {
        assert_eq!(call(1), 1);
    }

    fn call(req: u32) -> u32 {
        req
    }
}
";

#[test]
fn rust_a_macro_is_named_with_a_bang_and_a_function_without() {
    let files = [("src/method_routing.rs", METHOD_ROUTING_RS)];
    // The test calls its helper `call`, not the fn-local macro.
    let m = rust_layer(
        &files,
        "src/method_routing.rs",
        "fn call(req",
        "call",
        Direction::Callers,
    );
    assert_eq!(
        rust_links(&m),
        ["src/method_routing.rs:23:get_is_routed -> src/method_routing.rs:27:call Certain"]
    );
    let m = rust_layer(
        &files,
        "src/method_routing.rs",
        "macro_rules! call",
        "call",
        Direction::Callers,
    );
    assert_eq!(
        rust_links(&m),
        ["src/method_routing.rs:4:call_with_state -> src/method_routing.rs:5:call Certain"]
    );
}

#[test]
fn rust_tokens_of_a_macro_rules_body_are_no_calls() {
    let handler = "\
pub trait Handler {
    fn call(self) -> u32;
}

macro_rules! impl_handler {
    ($ty:ident) => {
        impl Handler for $ty {
            fn call(self) -> u32 {
                on(self.call())
            }
        }
    };
}

pub fn on(n: u32) -> u32 {
    n
}

pub fn get(n: u32) -> u32 {
    on(n)
}
";
    let files = [("src/handler.rs", handler)];
    let m = rust_layer(
        &files,
        "src/handler.rs",
        "pub fn on",
        "on",
        Direction::Callers,
    );
    assert_eq!(
        rust_links(&m),
        ["src/handler.rs:19:get -> src/handler.rs:15:on Certain"]
    );
    let m = rust_layer(
        &files,
        "src/handler.rs",
        "fn call(self) -> u32;",
        "call",
        Direction::Callers,
    );
    assert!(m.edges.is_empty(), "{:#?}", rust_links(&m));
}

#[test]
fn rust_a_name_before_a_path_separator_is_no_function() {
    let serve = "\
pub struct IncomingStream;

pub fn serve(listener: u32) -> u32 {
    listener
}
";
    let connect_info = "\
use crate::serve;

pub fn connect_info(stream: serve::IncomingStream) -> u32 {
    serve::serve(1)
}

pub fn remote(stream: serve::IncomingStream) -> u32 {
    0
}
";
    let files = [
        ("src/serve/mod.rs", serve),
        ("src/extract/connect_info.rs", connect_info),
    ];
    let m = rust_layer(
        &files,
        "src/serve/mod.rs",
        "pub fn serve",
        "serve",
        Direction::Callers,
    );
    assert_eq!(
        rust_links(&m),
        ["src/extract/connect_info.rs:3:connect_info -> src/serve/mod.rs:3:serve Likely"]
    );
}

#[test]
fn rust_a_module_path_names_its_file() {
    let module = |name: &str| {
        format!("pub fn module(ctx: u32) -> Option<String> {{\n    Some(\"{name}\".into())\n}}\n")
    };
    let (aws, conda, battery) = (module("aws"), module("conda"), module("battery"));
    let handle = "\
pub fn handle(name: &str) -> Option<String> {
    match name {
        \"aws\" => aws::module(1),
        \"conda\" => conda::module(2),
        _ => None,
    }
}
";
    let files = [
        ("src/modules/aws.rs", aws.as_str()),
        ("src/modules/battery.rs", battery.as_str()),
        ("src/modules/conda.rs", conda.as_str()),
        ("src/modules/mod.rs", handle),
    ];
    for path in ["src/modules/aws.rs", "src/modules/conda.rs"] {
        let m = rust_layer(&files, path, "pub fn module", "module", Direction::Callers);
        assert_eq!(
            rust_links(&m),
            [format!(
                "src/modules/mod.rs:1:handle -> {path}:1:module Likely"
            )],
        );
    }
    let m = rust_layer(
        &files,
        "src/modules/battery.rs",
        "pub fn module",
        "module",
        Direction::Callers,
    );
    assert!(m.edges.is_empty(), "{:#?}", rust_links(&m));
}

#[test]
fn rust_a_field_is_no_bare_call_and_std_imports_are_external() {
    let readiness = "\
pub struct ReadyCheck {
    ready: bool,
}

impl ReadyCheck {
    pub fn new() -> Self {
        Self { ready: false }
    }

    pub fn poll(&mut self) -> bool {
        self.ready
    }
}

pub fn ready(v: ()) {}
";
    let not_found = "\
use std::{
    future::ready,
    task::Poll,
};

pub fn call() -> Poll<()> {
    ready(());
    Poll::Pending
}
";
    let files = [
        ("src/readiness.rs", readiness),
        ("src/not_found.rs", not_found),
    ];
    let m = rust_layer(
        &files,
        "src/readiness.rs",
        "ready: bool",
        "ready",
        Direction::Callers,
    );
    assert_eq!(
        rust_links(&m),
        [
            "src/readiness.rs:10:poll -> src/readiness.rs:2:ready Certain",
            "src/readiness.rs:6:new -> src/readiness.rs:2:ready Certain",
        ]
    );
    // `ready` imported from `std` is not the workspace's.
    let m = rust_layer(
        &files,
        "src/readiness.rs",
        "pub fn ready",
        "ready",
        Direction::Callers,
    );
    assert!(m.edges.is_empty(), "{:#?}", rust_links(&m));
}

const PAYMENTS: &str = "\
pub struct Card;
pub struct Cash;

impl Card {
    pub fn refund(&self) -> u32 {
        fee()
    }
}

impl Cash {
    pub fn refund(&self) -> u32 {
        0
    }
}

fn fee() -> u32 {
    1
}
";

#[test]
fn a_named_symbol_maps_like_a_changed_one() {
    let files = [
        ("src/cart.rs", CART),
        ("src/checkout.rs", CHECKOUT),
        ("src/invoice.rs", OTHER),
    ];
    // `total` changed in a diff, and `total` named: the same map.
    let diff = map(&files, &[("src/cart.rs", (4, 5))]);
    let m = named(
        &files,
        &[name("src/cart.rs", "total")],
        MapLimits::default(),
    );
    assert_eq!(m.names, [Named::Mapped(0)], "{m:#?}");
    assert_eq!(describe(&m.map), describe(&diff));
    assert_eq!(links(&m.map), links(&diff));
    let total = &m.map.nodes[0];
    assert_eq!(
        (total.role, total.added, total.removed),
        (Role::Changed, 0, 0)
    );
    assert_eq!(total.container, ["Cart"]);
}

#[test]
fn an_unknown_symbol_is_reported_not_guessed() {
    let files = [("src/cart.rs", CART), ("src/checkout.rs", CHECKOUT)];
    let wrong_container = SymbolName {
        container: vec!["Invoice".into()],
        ..name("src/cart.rs", "total")
    };
    let m = named(
        &files,
        &[
            name("src/cart.rs", "refund"),
            name("src/nowhere.rs", "total"),
            // A file outside the index is not read, even if it exists.
            name("../outside.rs", "total"),
            wrong_container,
            name("src/checkout.rs", "checkout"),
        ],
        MapLimits::default(),
    );
    assert_eq!(m.names[0], Named::Unknown(Vec::new()));
    assert_eq!(m.names[1], Named::NoFile);
    assert_eq!(m.names[2], Named::NoFile);
    // The container ruled it out: the one it may have meant comes back.
    let Named::Unknown(near) = &m.names[3] else {
        panic!("{:#?}", m.names);
    };
    assert_eq!(near.len(), 1);
    assert_eq!(
        (near[0].container.as_slice(), near[0].lines),
        (&["Cart".to_owned()][..], (3, 6))
    );
    // The known one is still mapped, and nothing else is at the centre.
    assert!(matches!(m.names[4], Named::Mapped(_)), "{:#?}", m.names);
    let (nodes, _) = describe(&m.map);
    assert_eq!(
        nodes,
        ["Callee Cart", "Callee total", "Changed checkout"],
        "{m:#?}"
    );
}

#[test]
fn two_of_one_name_in_a_file_are_ambiguous_until_narrowed() {
    let files = [("src/pay.rs", PAYMENTS)];
    let m = named(
        &files,
        &[name("src/pay.rs", "refund")],
        MapLimits::default(),
    );
    let Named::Ambiguous(c) = &m.names[0] else {
        panic!("{:#?}", m.names);
    };
    let mut seen: Vec<(String, u32)> = c
        .iter()
        .map(|c| (c.container.join("::"), c.start.line))
        .collect();
    seen.sort();
    assert_eq!(seen, [("Card".to_owned(), 4), ("Cash".to_owned(), 10)]);
    assert!(m.map.nodes.is_empty());

    // By its container, or by a line of its definition.
    let by_container = SymbolName {
        container: vec!["Card".into()],
        ..name("src/pay.rs", "refund")
    };
    let by_line = SymbolName {
        line: Some(6),
        ..name("src/pay.rs", "refund")
    };
    for n in [by_container, by_line] {
        let m = named(&files, std::slice::from_ref(&n), MapLimits::default());
        assert_eq!(m.names, [Named::Mapped(0)], "{n:?}");
        assert_eq!(m.map.nodes[0].container, ["Card"]);
        assert_eq!(links(&m.map), ["refund -> fee Certain"], "{n:?}");
    }
    // A kind that rules both out: unknown, with both as candidates.
    let by_kind = SymbolName {
        kinds: vec![coqo_syntax::SymbolKind::Struct],
        ..name("src/pay.rs", "refund")
    };
    let m = named(&files, &[by_kind], MapLimits::default());
    assert!(
        matches!(&m.names[0], Named::Unknown(c) if c.len() == 2),
        "{:#?}",
        m.names
    );
}

#[test]
fn named_symbols_keep_the_maps_limits() {
    let files = [("src/cart.rs", CART), ("src/checkout.rs", CHECKOUT)];
    let m = named(
        &files,
        &[
            name("src/cart.rs", "sum"),
            // The same symbol twice is one node.
            name("src/cart.rs", "sum"),
            name("src/cart.rs", "apply_discount"),
        ],
        MapLimits {
            max_changed: 1,
            ..MapLimits::default()
        },
    );
    assert_eq!(
        m.names,
        [Named::Mapped(0), Named::Mapped(0), Named::LeftOut],
        "{m:#?}"
    );
    assert_eq!(m.map.more_changed, 1);
    let changed: Vec<&str> = m
        .map
        .nodes
        .iter()
        .filter(|n| n.role == Role::Changed)
        .map(|n| n.name.as_str())
        .collect();
    assert_eq!(changed, ["sum"]);
}

// ---- a language server's answers merged over the index (#1264) ---------------

/// `route` is defined twice, so the index can't tell which one `r.route()`
/// calls: only a server that knows `r`'s type can.
const SRV_ROUTER: &str = "\
pub struct Router;
impl Router {
    pub fn route(&self) -> u32 { 1 }
}
";
const SRV_OTHER: &str = "\
pub struct Other;
impl Other {
    pub fn route(&self) -> u32 { 2 }
}
";
const SRV_APP: &str = "\
use crate::router::Router;
pub fn serve(r: &Router) -> u32 {
    r.route() + helper()
}
pub fn helper() -> u32 { 3 }
pub fn tally() -> u32 { util::count() }
";
const SRV_UTIL: &str = "\
pub fn count() -> u32 { 0 }
";

fn server_files() -> [(&'static str, &'static str); 4] {
    [
        ("src/router.rs", SRV_ROUTER),
        ("src/other.rs", SRV_OTHER),
        ("src/app.rs", SRV_APP),
        ("src/util.rs", SRV_UTIL),
    ]
}

/// A definition's name, as a call hierarchy item names it.
fn def_site(path: &str, line: u32, col: u32) -> ServerSite {
    ServerSite {
        file: FileKey::new(0, path),
        line,
        utf8_col: col,
        what: SiteKind::Definition,
        sites: 1,
    }
}

/// The answer for node `ix` of `m`.
fn answer(
    m: &ChangeMap,
    ix: usize,
    callers: Option<Vec<ServerSite>>,
    callees: Option<Vec<ServerSite>>,
) -> ServerAnswer {
    ServerAnswer {
        file: m.nodes[ix].file.clone(),
        start: m.nodes[ix].start,
        callers,
        callees,
    }
}

/// `from -> to Confidence Source [disputed]`, sorted.
fn sourced(m: &ChangeMap) -> Vec<String> {
    let mut out: Vec<String> = m
        .edges
        .iter()
        .map(|e| {
            format!(
                "{} -> {} {:?} {:?}{}",
                m.nodes[e.from].name,
                m.nodes[e.to].name,
                e.confidence,
                e.source,
                if e.disputed { " disputed" } else { "" }
            )
        })
        .collect();
    out.sort();
    out
}

fn merged(m: ChangeMap, answers: &[ServerAnswer]) -> ChangeMap {
    let texts: HashMap<FileKey, String> = server_files()
        .iter()
        .map(|(p, t)| (FileKey::new(0, *p), (*t).to_owned()))
        .collect();
    let read = |k: &FileKey| texts.get(k).cloned();
    merge_server(m, answers, &read, MapLimits::default()).0
}

#[test]
fn a_call_through_a_typed_receiver_comes_from_the_server_certain() {
    let files = server_files();
    let mut route = name("src/router.rs", "route");
    route.container = vec!["Router".into()];
    let m = named(
        &files,
        &[route, name("src/app.rs", "serve")],
        MapLimits::default(),
    )
    .map;
    // The index can't tell the two `route`s apart.
    assert!(!has(&m, "serve -> route"), "{:#?}", sourced(&m));
    let (route_ix, serve_ix) = (0, 1);
    let m = merged(
        m.clone(),
        &[
            answer(&m, route_ix, Some(vec![def_site("src/app.rs", 1, 7)]), None),
            answer(
                &m,
                serve_ix,
                None,
                Some(vec![
                    def_site("src/router.rs", 2, 11),
                    def_site("src/app.rs", 4, 7),
                ]),
            ),
        ],
    );
    let links = sourced(&m);
    assert!(
        links.contains(&"serve -> route Certain Server".to_owned()),
        "{links:#?}"
    );
    // The same-file plain call: found by both.
    assert!(
        links.contains(&"serve -> helper Certain Both".to_owned()),
        "{links:#?}"
    );
    // Only one `route` is on the map: `Router`'s.
    let routes: Vec<&[String]> = m
        .nodes
        .iter()
        .filter(|n| n.name == "route")
        .map(|n| n.container.as_slice())
        .collect();
    assert_eq!(routes, [["Router".to_owned()]]);
}

#[test]
fn an_index_link_the_server_contradicts_goes_if_likely_and_is_flagged_if_certain() {
    let files = server_files();
    let m = named(
        &files,
        &[name("src/app.rs", "helper"), name("src/util.rs", "count")],
        MapLimits::default(),
    )
    .map;
    let before = sourced(&m);
    assert!(
        before.contains(&"serve -> helper Certain Index".to_owned()),
        "{before:#?}"
    );
    assert!(
        before.contains(&"tally -> count Likely Index".to_owned()),
        "{before:#?}"
    );
    // A server answered for both and listed neither caller.
    let answers = [
        answer(&m, 0, Some(Vec::new()), None),
        answer(&m, 1, Some(Vec::new()), None),
    ];
    let after = sourced(&merged(m.clone(), &answers));
    assert_eq!(after, ["serve -> helper Certain Index disputed"]);
    // No answer for a side: the index's links stay as they were.
    let unanswered = [answer(&m, 0, None, None), answer(&m, 1, None, None)];
    assert_eq!(sourced(&merged(m, &unanswered)), before);
}

#[test]
fn server_callers_keep_the_callers_limit() {
    let files = server_files();
    let m = named(
        &files,
        &[name("src/util.rs", "count")],
        MapLimits::default(),
    )
    .map;
    // Two callers from the server and one (likely) from the index, which
    // the server lists too, with a limit of two.
    let sites = vec![
        def_site("src/app.rs", 5, 7),
        def_site("src/app.rs", 1, 7),
        def_site("src/app.rs", 4, 7),
    ];
    let texts: HashMap<FileKey, String> = files
        .iter()
        .map(|(p, t)| (FileKey::new(0, *p), (*t).to_owned()))
        .collect();
    let read = |k: &FileKey| texts.get(k).cloned();
    let limits = MapLimits {
        max_callers: 2,
        ..MapLimits::default()
    };
    let (m, _) = merge_server(
        m.clone(),
        &[answer(&m, 0, Some(sites), None)],
        &read,
        limits,
    );
    let links = sourced(&m);
    assert_eq!(links.len(), 2, "{links:#?}");
    assert!(
        links.contains(&"tally -> count Certain Both".to_owned()),
        "{links:#?}"
    );
    let count = m.nodes.iter().find(|n| n.name == "count").unwrap();
    assert_eq!(count.more_callers, 1);
}
