// SPDX-License-Identifier: Apache-2.0

//! Approximate definition and references across files, including Java and
//! Kotlin in one Maven project.

use std::collections::HashMap;
use std::sync::Arc;

use coqo_symbols::nav::{
    self, Confidence, RefConfidence, RefLimits, definition_at, references_at, references_named,
};
use coqo_symbols::{FileKey, FileSymbols, Stamp, SymbolIndex, indexed_language};
use coqo_syntax::Document;

/// A small workspace in memory.
struct Ws {
    texts: HashMap<FileKey, String>,
    index: SymbolIndex,
}

impl Ws {
    fn new(files: &[(&str, &str)]) -> Self {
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
        Self { texts, index }
    }

    fn doc(&self, path: &str) -> (FileKey, Document) {
        let key = FileKey::new(0, path);
        let text = self.texts[&key].clone();
        (key, Document::new(indexed_language(path).unwrap(), text))
    }

    /// The offset of the `nth` (0-based) whole `word` in `path`, plus `into`.
    fn at(&self, path: &str, word: &str, nth: usize) -> usize {
        let text = &self.texts[&FileKey::new(0, path)];
        text.match_indices(word)
            .filter(|(i, _)| {
                let before = text[..*i].chars().next_back();
                let after = text[i + word.len()..].chars().next();
                !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
                    && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
            })
            .nth(nth)
            .unwrap_or_else(|| panic!("{word} #{nth} not in {path}"))
            .0
            + 1
    }

    fn definition(&mut self, path: &str, word: &str, nth: usize) -> Vec<(String, Confidence)> {
        let (key, doc) = self.doc(path);
        let offset = self.at(path, word, nth);
        let snap = self.index.snapshot();
        definition_at(&doc, &key, offset, &snap, &[], 10)
            .definitions
            .into_iter()
            .map(|d| {
                let mut c = d.container.join(".");
                if !c.is_empty() {
                    c.push('.');
                }
                (
                    format!("{}:{}:{c}{}", d.file.path, d.start.line + 1, d.name),
                    d.confidence,
                )
            })
            .collect()
    }

    fn references(&mut self, path: &str, word: &str, nth: usize) -> nav::ReferencesOutcome {
        let (key, doc) = self.doc(path);
        let offset = self.at(path, word, nth);
        let listing = self.index.listing();
        let texts = &self.texts;
        let read = |k: &FileKey| texts.get(k).cloned();
        references_at(
            &doc,
            &key,
            offset,
            &listing,
            &read,
            None,
            RefLimits::default(),
        )
    }
}

fn places(out: &nav::ReferencesOutcome) -> Vec<String> {
    out.references
        .iter()
        .map(|r| {
            format!(
                "{}:{}{}",
                r.file.path,
                r.start.line + 1,
                if r.definition { "*" } else { "" }
            )
        })
        .collect()
}

const CART_KT: &str = r#"package shop

data class Cart(val items: List<Item>) {
    fun total(): Long {
        return items.sumOf { it.price }
    }
}

fun emptyCart(): Cart {
    return Cart(emptyList())
}
"#;

const CHECKOUT_JAVA: &str = r#"package shop;

import shop.Cart;

public class CheckoutService {
    private final Cart cart;

    public CheckoutService(Cart cart) {
        this.cart = cart;
    }

    public long place(int count) {
        long sum = cart.total();
        for (int i = 0; i < count; i++) {
            sum += i;
        }
        return sum + helper(count);
    }

    private long helper(int count) {
        return count * 2;
    }
}
"#;

const ORDER_JAVA: &str = r#"package billing;

public class Order {
    public long total() { return 0; }
    // place is mentioned in a comment only
    String note = "place";
}
"#;

const WEB_TS: &str = r#"export function place(n: number): number { return n }
export class Cart { total(): number { return 1 } }
"#;

fn jvm() -> Ws {
    Ws::new(&[
        ("src/main/kotlin/shop/Cart.kt", CART_KT),
        ("src/main/java/shop/CheckoutService.java", CHECKOUT_JAVA),
        ("src/main/java/billing/Order.java", ORDER_JAVA),
        ("web/src/cart.ts", WEB_TS),
    ])
}

const JAVA: &str = "src/main/java/shop/CheckoutService.java";
const KOTLIN: &str = "src/main/kotlin/shop/Cart.kt";

#[test]
fn java_finds_a_kotlin_class_and_its_method() {
    let mut ws = jvm();
    // `Cart` in Java is the Kotlin class: imported, and not the TS one.
    let defs = ws.definition(JAVA, "Cart", 1);
    assert_eq!(
        defs,
        [(
            "src/main/kotlin/shop/Cart.kt:3:Cart".to_owned(),
            Confidence::Imported
        )]
    );
    // `cart.total()`: the field `cart` is a `Cart`, so `total` is the Kotlin
    // class's (#574), not `Order.total` nor the TypeScript one.
    let defs = ws.definition(JAVA, "total", 0);
    assert_eq!(
        defs,
        [(
            "src/main/kotlin/shop/Cart.kt:4:Cart.total".to_owned(),
            Confidence::Member
        )]
    );
}

#[test]
fn kotlin_finds_java_in_the_same_package() {
    let mut ws = Ws::new(&[
        (
            KOTLIN,
            "package shop\n\nfun pay(s: CheckoutService) = s.place(1)\n",
        ),
        (JAVA, CHECKOUT_JAVA),
        ("src/main/java/billing/Order.java", ORDER_JAVA),
    ]);
    let defs = ws.definition(KOTLIN, "CheckoutService", 0);
    assert_eq!(
        defs,
        [(
            "src/main/java/shop/CheckoutService.java:5:CheckoutService".to_owned(),
            Confidence::SamePackage
        )]
    );
    let defs = ws.definition(KOTLIN, "place", 0);
    assert_eq!(
        defs[0].0,
        "src/main/java/shop/CheckoutService.java:12:CheckoutService.place"
    );
}

#[test]
fn locals_declarations_and_this_file() {
    let mut ws = jvm();
    // A parameter, used in the method.
    let defs = ws.definition(JAVA, "count", 1);
    assert_eq!(defs, [(format!("{JAVA}:12:count"), Confidence::Local)]);
    // A local variable.
    let defs = ws.definition(JAVA, "sum", 2);
    assert_eq!(defs, [(format!("{JAVA}:13:sum"), Confidence::Local)]);
    // On a definition's own name.
    let defs = ws.definition(JAVA, "helper", 1);
    assert_eq!(
        defs,
        [(
            format!("{JAVA}:20:CheckoutService.helper"),
            Confidence::Declaration
        )]
    );
    // A call to a method of the enclosing class.
    let defs = ws.definition(JAVA, "helper", 0);
    assert_eq!(
        defs,
        [(
            format!("{JAVA}:20:CheckoutService.helper"),
            Confidence::Member
        )]
    );
    // `this.cart` is the field, not the parameter.
    let defs = ws.definition(JAVA, "cart", 2);
    assert_eq!(
        defs,
        [(format!("{JAVA}:6:CheckoutService.cart"), Confidence::Member)]
    );
}

#[test]
fn references_of_a_local_stay_in_its_scope() {
    let mut ws = jvm();
    let out = ws.references(JAVA, "count", 1);
    assert!(out.local);
    assert_eq!(
        places(&out),
        [
            format!("{JAVA}:12*"),
            format!("{JAVA}:14"),
            format!("{JAVA}:17")
        ]
    );
    assert!(
        out.references
            .iter()
            .all(|r| r.confidence == RefConfidence::Scoped)
    );
}

#[test]
fn references_across_java_and_kotlin_skip_comments_strings_and_other_families() {
    let mut ws = jvm();
    let out = ws.references(KOTLIN, "total", 0);
    assert!(!out.local);
    assert_eq!(
        places(&out),
        [
            "src/main/java/billing/Order.java:4*",
            "src/main/java/shop/CheckoutService.java:13",
            "src/main/kotlin/shop/Cart.kt:4*",
        ]
    );
    // `place` in Order.java is a comment and a string: not references.
    let out = ws.references(JAVA, "place", 0);
    assert_eq!(places(&out), [format!("{JAVA}:12*")]);
    assert!(out.references[0].preview.starts_with("public long place"));
    // By name, every family.
    let listing = ws.index.listing();
    let texts = ws.texts.clone();
    let read = |k: &FileKey| texts.get(k).cloned();
    let out = references_named("place", None, &listing, None, &read, RefLimits::default());
    assert_eq!(out.references.len(), 2);
    assert_eq!(out.files_searched, 4);
    let out = references_named(
        "total",
        None,
        &listing,
        None,
        &read,
        RefLimits {
            max_results: 1,
            deadline: None,
        },
    );
    assert!(out.truncated);
    assert_eq!(out.references.len(), 1);
}

#[test]
fn typescript_imports_and_qualifiers() {
    let mut ws = Ws::new(&[
        (
            "web/src/checkout.ts",
            "import { Cart } from './cart';\nimport { Order } from './order';\n\nexport function run(c: Cart) {\n  const o = new Order();\n  return c.total() + Order.count;\n}\n",
        ),
        (
            "web/src/cart.ts",
            "export class Cart {\n  total(): number { return 1 }\n}\n",
        ),
        (
            "web/src/order.ts",
            "export class Order {\n  static count = 0;\n  total(): number { return 2 }\n}\n",
        ),
        ("web/lib/other.ts", "export class Cart {}\n"),
    ]);
    // The import names the file: that one only, not the other `Cart`
    // (#1262).
    let defs = ws.definition("web/src/checkout.ts", "Cart", 1);
    assert_eq!(
        defs,
        [("web/src/cart.ts:1:Cart".to_owned(), Confidence::Imported)]
    );
    // A qualifier naming the container wins.
    let defs = ws.definition("web/src/checkout.ts", "count", 0);
    assert_eq!(defs[0].0, "web/src/order.ts:2:Order.count");
    // A parameter: local.
    let defs = ws.definition("web/src/checkout.ts", "c", 1);
    assert_eq!(
        defs,
        [("web/src/checkout.ts:4:c".to_owned(), Confidence::Local)]
    );
}

#[test]
fn go_php_and_rust_resolve_by_name_and_scope() {
    let mut ws = Ws::new(&[
        (
            "pkg/shop/cart.go",
            "package shop\n\ntype Cart struct{ n int }\n\nfunc (c *Cart) Total() int {\n\tx := c.n\n\treturn x\n}\n",
        ),
        (
            "pkg/shop/use.go",
            "package shop\n\nfunc Use(c *Cart) int { return c.Total() }\n",
        ),
        (
            "src/Checkout.php",
            "<?php\nclass Checkout {\n  public function total(int $n): int { $m = $n; return $m; }\n}\nfunction run() { return (new Checkout())->total(1); }\n",
        ),
        (
            "src/lib.rs",
            "pub struct Cart;\nimpl Cart { pub fn total(&self) -> u32 { let x = 1; x } }\nfn run(c: Cart) -> u32 { c.total() }\n",
        ),
    ]);
    assert_eq!(
        ws.definition("pkg/shop/use.go", "Total", 0)[0],
        (
            "pkg/shop/cart.go:5:Cart.Total".to_owned(),
            Confidence::SamePackage
        )
    );
    assert_eq!(
        ws.definition("pkg/shop/cart.go", "x", 1),
        [("pkg/shop/cart.go:6:x".to_owned(), Confidence::Local)]
    );
    // PHP's resolver (#1261) reads `(new Checkout())` as a `Checkout`.
    assert_eq!(
        ws.definition("src/Checkout.php", "total", 1)[0],
        (
            "src/Checkout.php:3:Checkout.total".to_owned(),
            Confidence::Member
        )
    );
    assert_eq!(
        ws.definition("src/Checkout.php", "m", 1),
        [("src/Checkout.php:3:m".to_owned(), Confidence::Local)]
    );
    assert_eq!(
        ws.definition("src/lib.rs", "total", 1)[0],
        ("src/lib.rs:2:Cart.total".to_owned(), Confidence::SameFile)
    );
    assert_eq!(
        ws.definition("src/lib.rs", "x", 1),
        [("src/lib.rs:2:x".to_owned(), Confidence::Local)]
    );
    // Not on an identifier: nothing.
    let (key, doc) = ws.doc("src/lib.rs");
    let snap = ws.index.snapshot();
    let out = definition_at(&doc, &key, 0, &snap, &[], 10);
    assert!(out.identifier.is_none(), "{out:?}");
    assert!(out.definitions.is_empty());
}
