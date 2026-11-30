// SPDX-License-Identifier: Apache-2.0

//! The scoped resolver (#574): Java and Kotlin definitions through
//! imports, packages, declared receiver types and supertypes, without a
//! language server.

use std::collections::HashMap;
use std::sync::Arc;

use coqo_symbols::nav::{
    Confidence, DefinitionOutcome, IndexFiles, RefConfidence, RefLimits, definition_at,
    references_at,
};
use coqo_symbols::{FileKey, FileSymbols, Stamp, SymbolIndex, indexed_language};
use coqo_syntax::Document;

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

    /// The references of the `nth` whole `word` in `path`, checked by the
    /// resolver: `path:line:r` (resolved) or `path:line:?` (possible).
    fn refs(&mut self, path: &str, word: &str, nth: usize) -> Vec<String> {
        let key = FileKey::new(0, path);
        let offset = self.offset(path, word, nth);
        let doc = Document::new(indexed_language(path).unwrap(), self.texts[&key].clone());
        let snap = self.index.snapshot();
        let listing = self.index.listing();
        let texts = &self.texts;
        let read = |k: &FileKey| texts.get(k).cloned();
        let index = IndexFiles {
            snapshot: &snap,
            overlay: &[],
        };
        let out = references_at(
            &doc,
            &key,
            offset,
            &listing,
            &read,
            Some(index),
            RefLimits::default(),
        );
        out.references
            .iter()
            .map(|r| {
                let how = match r.confidence {
                    RefConfidence::Resolved => "r",
                    RefConfidence::Name => "?",
                    RefConfidence::Scoped => "local",
                };
                format!("{}:{}:{how}", r.file.path, r.start.line + 1)
            })
            .collect()
    }

    fn offset(&self, path: &str, word: &str, nth: usize) -> usize {
        let key = FileKey::new(0, path);
        let text = &self.texts[&key];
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

    /// The definition of the `nth` whole `word` in `path`.
    fn outcome(&mut self, path: &str, word: &str, nth: usize) -> DefinitionOutcome {
        let key = FileKey::new(0, path);
        let text = self.texts[&key].clone();
        let offset = self.offset(path, word, nth);
        let doc = Document::new(indexed_language(path).unwrap(), text);
        let snap = self.index.snapshot();
        definition_at(&doc, &key, offset, &snap, &[], 10)
    }

    /// `path:line:Container.name` of each candidate, and whether the
    /// outcome is resolved.
    fn def(&mut self, path: &str, word: &str, nth: usize) -> (Vec<String>, bool) {
        let out = self.outcome(path, word, nth);
        let defs = out
            .definitions
            .iter()
            .map(|d| {
                let mut c = d.container.join(".");
                if !c.is_empty() {
                    c.push('.');
                }
                format!("{}:{}:{c}{}", d.file.path, d.start.line + 1, d.name)
            })
            .collect();
        (defs, out.resolved)
    }

    /// The one resolved definition.
    fn one(&mut self, path: &str, word: &str, nth: usize) -> String {
        let (defs, resolved) = self.def(path, word, nth);
        assert!(
            resolved && defs.len() == 1,
            "{word} #{nth}: {defs:?}, resolved: {resolved}"
        );
        defs.into_iter().next().unwrap()
    }
}

// ---- Java ----------------------------------------------------------------

const ORDER: &str = "src/main/java/shop/order/Order.java";
const INVOICE: &str = "src/main/java/shop/billing/Invoice.java";
const REPO: &str = "src/main/java/shop/order/OrderRepository.java";
const RULES: &str = "src/main/java/shop/pricing/Rules.java";
const SERVICE: &str = "src/main/java/shop/app/Service.java";

fn java() -> Ws {
    Ws::new(&[
        (
            ORDER,
            r#"package shop.order;

public class Order {
    private final long total;
    public Order(long total) { this.total = total; }
    public Order(long total, String note) { this.total = total; }
    public long total() { return total; }
    public Status status() { return Status.OPEN; }
    public void add(int n) {}
    public void add(int n, int m) {}
    public enum Status { OPEN, PAID }
}
"#,
        ),
        (
            INVOICE,
            r#"package shop.billing;

public class Invoice {
    public long total() { return 1; }
}
"#,
        ),
        (
            REPO,
            r#"package shop.order;

import java.util.List;

public interface OrderRepository {
    Order find(String id);
    List<Order> all();
}
"#,
        ),
        (
            RULES,
            r#"package shop.pricing;

public abstract class Rule {
    public long apply(long amount) { return amount; }
    public static long round(long x) { return x; }
}
class Volume extends Rule {
    public long volume() { return 0; }
}
"#,
        ),
        (
            SERVICE,
            r#"package shop.app;

import java.util.List;
import shop.order.*;
import shop.order.Order.Status;
import shop.billing.Invoice;
import static shop.pricing.Rule.round;

public class Service extends Base {
    private final OrderRepository repo;
    private Invoice invoice;

    public long run(String id, List<Order> orders) {
        Order o = repo.find(id);
        var fresh = new Order(1);
        Order two = new Order(1, "x");
        long a = o.total() + invoice.total() + fresh.total();
        long b = this.repo.find(id).total();
        o.add(1, 2);
        orders.forEach(x -> x.total());
        orders.size();
        id.length();
        Status s = o.status();
        if (s == Status.PAID) { helper(); }
        return round(a + b) + ((Order) null).total() + super.base();
    }

    private void helper() {}
}

class Base {
    long base() { return 0; }
}
"#,
        ),
    ])
}

#[test]
fn java_receivers_typed_by_locals_fields_and_var() {
    let mut ws = java();
    // `o` is declared `Order`: Order.total, not Invoice.total.
    assert_eq!(
        ws.one(SERVICE, "total", 0),
        format!("{ORDER}:7:Order.total")
    );
    // A field declared `Invoice`.
    assert_eq!(
        ws.one(SERVICE, "total", 1),
        format!("{INVOICE}:4:Invoice.total")
    );
    // `var fresh = new Order(1)`.
    assert_eq!(
        ws.one(SERVICE, "total", 2),
        format!("{ORDER}:7:Order.total")
    );
    // `this.repo.find(id).total()`: a field, then a declared return type.
    assert_eq!(
        ws.one(SERVICE, "total", 3),
        format!("{ORDER}:7:Order.total")
    );
    // `((Order) null).total()`: a cast.
    assert_eq!(
        ws.one(SERVICE, "total", 5),
        format!("{ORDER}:7:Order.total")
    );
}

#[test]
fn java_imports_packages_and_static_imports() {
    let mut ws = java();
    // A wildcard import.
    assert_eq!(
        ws.one(SERVICE, "OrderRepository", 0),
        format!("{REPO}:5:OrderRepository")
    );
    // An explicit import.
    assert_eq!(
        ws.one(SERVICE, "Invoice", 1),
        format!("{INVOICE}:3:Invoice")
    );
    // A nested type, imported; and an enum constant through it.
    assert_eq!(
        ws.one(SERVICE, "Status", 1),
        format!("{ORDER}:11:Order.Status")
    );
    assert_eq!(
        ws.one(SERVICE, "PAID", 0),
        format!("{ORDER}:11:Order.Status.PAID")
    );
    // A static import of a method.
    assert_eq!(ws.one(SERVICE, "round", 1), format!("{RULES}:5:Rule.round"));
    // The import line itself.
    assert_eq!(
        ws.one(SERVICE, "Invoice", 0),
        format!("{INVOICE}:3:Invoice")
    );
    // The same package, unimported: `Order` in OrderRepository.
    assert_eq!(ws.one(REPO, "Order", 0), format!("{ORDER}:3:Order"));
}

#[test]
fn java_constructors_overloads_supertypes_and_the_enclosing_class() {
    let mut ws = java();
    // `new Order(1)` and `new Order(1, "x")`: the constructor that fits.
    assert_eq!(
        ws.one(SERVICE, "Order", 3),
        format!("{ORDER}:5:Order.Order")
    );
    assert_eq!(
        ws.one(SERVICE, "Order", 5),
        format!("{ORDER}:6:Order.Order")
    );
    // `o.add(1, 2)`: the two-argument overload.
    assert_eq!(ws.one(SERVICE, "add", 0), format!("{ORDER}:10:Order.add"));
    // A method of the enclosing class, and `super.base()`.
    assert_eq!(
        ws.one(SERVICE, "helper", 0),
        format!("{SERVICE}:28:Service.helper")
    );
    assert_eq!(
        ws.one(SERVICE, "base", 0),
        format!("{SERVICE}:32:Base.base")
    );
    // An inherited method, through `extends`.
    let mut ws = Ws::new(&[
        (RULES, ws.texts[&FileKey::new(0, RULES)].clone().as_str()),
        (
            "src/main/java/shop/pricing/Use.java",
            "package shop.pricing;\nclass Use {\n  long f(Volume v) { return v.apply(1) + v.volume(); }\n}\n",
        ),
    ]);
    assert_eq!(
        ws.one("src/main/java/shop/pricing/Use.java", "apply", 0),
        format!("{RULES}:4:Rule.apply")
    );
}

#[test]
fn java_library_receivers_and_unknown_types() {
    let mut ws = java();
    // `orders` is a `java.util.List`, `id` a `String`: outside the
    // workspace, so nothing, not a name match.
    for word in ["size", "length"] {
        let out = ws.outcome(SERVICE, word, 0);
        assert!(out.external, "{word}: {out:?}");
        assert!(out.definitions.is_empty(), "{word}: {out:?}");
    }
    // A lambda's parameter has no written type: a ranked guess.
    let (defs, resolved) = ws.def(SERVICE, "total", 4);
    assert!(!resolved);
    assert!(defs.len() >= 2, "{defs:?}");
}

// ---- Kotlin ----------------------------------------------------------------

const CART: &str = "src/main/kotlin/shop/cart/Cart.kt";
const CART_EXT: &str = "src/main/kotlin/shop/cart/CartExt.kt";
const MONEY: &str = "src/main/kotlin/shop/util/Money.kt";
const ACCOUNT: &str = "src/main/java/shop/account/Account.java";
const CHECKOUT: &str = "src/main/kotlin/shop/app/Checkout.kt";

fn kotlin() -> Ws {
    Ws::new(&[
        (
            CART,
            r#"package shop.cart
import shop.account.Account

open class Base {
    fun base(): Int = 0
}

class Cart(val items: List<String>, val owner: Account?) : Base() {
    val total: Long = 0
    fun total(times: Int): Long = total * times
    companion object {
        fun empty(): Cart = Cart(emptyList(), null)
    }
}

class Other {
    fun total(): Long = 1
}
"#,
        ),
        (
            CART_EXT,
            "package shop.cart\n\nfun Cart.discount(): Long = 0\n\nfun newCart(): Cart = Cart.empty()\n",
        ),
        (
            MONEY,
            "package shop.util\n\nfun format(x: Long): String = x.toString()\n",
        ),
        (
            ACCOUNT,
            r#"package shop.account;

public class Account {
    public String getName() { return ""; }
    public boolean isActive() { return true; }
}
"#,
        ),
        (
            CHECKOUT,
            r#"package shop.app

import shop.cart.Cart as Basket
import shop.cart.*
import shop.util.format
import shop.account.Account

class Checkout(private val basket: Basket) {
    fun run(a: Account): String {
        val c: Basket = Basket.empty()
        val d = Basket(listOf(), a)
        val e = newCart()
        c.total(2)
        d.total(3)
        e.total(4)
        basket.owner!!.name
        a.isActive
        c.discount()
        c.base()
        listOf(1).map { it.toString() }
        return format(c.total)
    }
}
"#,
        ),
    ])
}

#[test]
fn kotlin_aliases_wildcards_and_typed_locals() {
    let mut ws = kotlin();
    // An alias of an explicit import.
    assert_eq!(ws.one(CHECKOUT, "Basket", 1), format!("{CART}:8:Cart"));
    // `Basket.empty()`: a companion object's function.
    assert_eq!(
        ws.one(CHECKOUT, "empty", 0),
        format!("{CART}:12:Cart.empty")
    );
    // `c: Basket`, `d = Basket(…)`, `e = newCart()` (a declared return
    // type): `total(n)` is the function, not the property, nor Other's.
    for nth in [0, 1, 2] {
        assert_eq!(
            ws.one(CHECKOUT, "total", nth),
            format!("{CART}:10:Cart.total"),
            "total #{nth}"
        );
    }
    // `c.total` without a call: the property.
    assert_eq!(ws.one(CHECKOUT, "total", 3), format!("{CART}:9:Cart.total"));
    // A top-level function, imported; one through a wildcard import.
    assert_eq!(ws.one(CHECKOUT, "format", 1), format!("{MONEY}:3:format"));
    assert_eq!(
        ws.one(CHECKOUT, "newCart", 0),
        format!("{CART_EXT}:5:newCart")
    );
    // A supertype's member.
    assert_eq!(ws.one(CHECKOUT, "base", 0), format!("{CART}:5:Base.base"));
}

#[test]
fn kotlin_reads_java_getters_as_properties() {
    let mut ws = kotlin();
    // `basket.owner!!.name`: a constructor property, then Java's getter.
    assert_eq!(
        ws.one(CHECKOUT, "name", 0),
        format!("{ACCOUNT}:4:Account.getName")
    );
    assert_eq!(
        ws.one(CHECKOUT, "isActive", 0),
        format!("{ACCOUNT}:5:Account.isActive")
    );
}

#[test]
fn kotlin_extensions_and_the_standard_library() {
    let mut ws = kotlin();
    // An extension function: found in scope, but not certain.
    let (defs, resolved) = ws.def(CHECKOUT, "discount", 0);
    assert_eq!(defs, [format!("{CART_EXT}:3:discount")]);
    assert!(!resolved);
    // `listOf` is the standard library's.
    let out = ws.outcome(CHECKOUT, "listOf", 1);
    assert!(out.external && out.definitions.is_empty(), "{out:?}");
}

#[test]
fn java_calls_kotlin_properties_through_getters() {
    let mut ws = Ws::new(&[
        (CART, kotlin().texts[&FileKey::new(0, CART)].as_str()),
        (
            "src/main/java/shop/cart/Use.java",
            "package shop.cart;\nclass Use {\n  long f(Cart c) { return c.getTotal() + c.getItems().size(); }\n}\n",
        ),
    ]);
    assert_eq!(
        ws.one("src/main/java/shop/cart/Use.java", "getTotal", 0),
        format!("{CART}:9:Cart.total")
    );
    assert_eq!(
        ws.one("src/main/java/shop/cart/Use.java", "getItems", 0),
        format!("{CART}:8:Cart.items")
    );
}

#[test]
fn the_resolver_sees_unsaved_text() {
    // The file being resolved is read from its text, not the index: a
    // field added since the last save already types its receiver.
    let mut ws = java();
    let key = FileKey::new(0, SERVICE);
    let edited = ws.texts[&key].replace(
        "private Invoice invoice;",
        "private Invoice invoice;\n    private Order last;\n    long g() { return last.total(); }",
    );
    ws.texts.insert(key, edited);
    assert_eq!(
        ws.one(SERVICE, "total", 0),
        format!("{ORDER}:7:Order.total")
    );
    let _ = Confidence::Member;
}

#[test]
fn java_references_are_checked_by_the_resolver() {
    let mut ws = java();
    // `Order.total()`: its calls through typed receivers are certain; the
    // lambda's `x.total()` is possible; `Invoice.total()`, the field and
    // the constructor's parameter of the same name are left out.
    let want: Vec<String> = [
        (SERVICE, 17, "r"),
        (SERVICE, 17, "r"),
        (SERVICE, 18, "r"),
        (SERVICE, 20, "?"),
        (SERVICE, 25, "r"),
        (ORDER, 7, "r"),
    ]
    .iter()
    .map(|(p, l, h)| format!("{p}:{l}:{h}"))
    .collect();
    assert_eq!(ws.refs(SERVICE, "total", 0), want);
    // The same from the declaration.
    assert_eq!(ws.refs(ORDER, "total", 7), want);
    // The field `total`: `this.total` and the method's `return total`,
    // not the parameters nor the method; the lambda's call can't be told.
    let mut field = vec![format!("{SERVICE}:20:?")];
    field.extend([4, 5, 6, 7].map(|l| format!("{ORDER}:{l}:r")));
    assert_eq!(ws.refs(ORDER, "total", 0), field);
    // A class: its constructors' names and `new Order(…)` count as it.
    let order = ws.refs(SERVICE, "Order", 1);
    assert!(order.iter().all(|r| r.ends_with(":r")), "{order:?}");
    for line in [3, 5, 6] {
        assert!(order.contains(&format!("{ORDER}:{line}:r")), "{order:?}");
    }
    for line in [13, 14, 15, 16, 25] {
        assert!(order.contains(&format!("{SERVICE}:{line}:r")), "{order:?}");
    }
    assert!(order.contains(&format!("{REPO}:6:r")), "{order:?}");
}
