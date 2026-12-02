// SPDX-License-Identifier: Apache-2.0

//! The index holds the definitions of each indexed language: functions,
//! methods, classes, interfaces, structs, enums, traits, constants and
//! fields, with their containers and name positions.

use coqo_symbols::{FileSymbols, INDEXED_LANGUAGES, Pos, indexed_language};
use coqo_syntax::Language;

/// `kind container.name` of every symbol of `text` as file `path`.
fn index(path: &str, text: &str) -> Vec<String> {
    let lang = indexed_language(path).unwrap_or_else(|| panic!("{path} is not indexed"));
    let file = FileSymbols::extract(lang, text);
    file.iter()
        .map(|s| {
            let c = s.container_path(".");
            if c.is_empty() {
                format!("{} {}", s.kind(), s.name())
            } else {
                format!("{} {c}.{}", s.kind(), s.name())
            }
        })
        .collect()
}

fn has(found: &[String], expected: &[&str]) {
    for e in expected {
        assert!(found.iter().any(|f| f == e), "{e} missing from {found:#?}");
    }
}

#[test]
fn every_indexed_language_is_bundled() {
    for id in INDEXED_LANGUAGES {
        assert!(Language::by_id(id).is_some(), "{id}");
    }
    for data in [
        "pom.xml",
        "package.json",
        "Cargo.toml",
        "a.yaml",
        "README.md",
        "a.css",
    ] {
        assert!(indexed_language(data).is_none(), "{data}");
    }
}

#[test]
fn java() {
    let found = index(
        "src/main/java/shop/CheckoutService.java",
        r#"package shop;

public class CheckoutService implements Payable {
    public static final int MAX_ITEMS = 50;
    private final Cart cart;

    public CheckoutService(Cart cart) { this.cart = cart; }

    public Order place(int count) { return new Order(count); }

    enum State { OPEN, CLOSED }
}

interface Payable { long total(); }
"#,
    );
    has(
        &found,
        &[
            "class CheckoutService",
            // Java tags `static final` fields as fields.
            "field CheckoutService.MAX_ITEMS",
            "field CheckoutService.cart",
            "constructor CheckoutService.CheckoutService",
            "method CheckoutService.place",
            "enum CheckoutService.State",
            "enum_member CheckoutService.State.OPEN",
            "interface Payable",
            "method Payable.total",
        ],
    );
}

#[test]
fn kotlin() {
    let found = index(
        "src/main/kotlin/shop/Cart.kt",
        r#"package shop

const val MAX_CART = 10

data class Cart(val items: List<Item>) {
    var discount: Int = 0
    fun total(): Long = items.sumOf { it.price }
    companion object { fun empty() = Cart(emptyList()) }
}

interface Priced { fun price(): Long }

enum class Status { OPEN, CLOSED }

object Registry {
    fun lookup(id: String): Cart {
        return Cart(emptyList())
    }
}

fun checkout(cart: Cart): Order = Order(cart.total())
"#,
    );
    has(
        &found,
        &[
            "constant MAX_CART",
            "class Cart",
            "field Cart.items",
            "field Cart.discount",
            "method Cart.total",
            "interface Priced",
            "method Priced.price",
            "enum Status",
            "enum_member Status.OPEN",
            "class Registry",
            "method Registry.lookup",
            "function checkout",
        ],
    );
}

#[test]
fn typescript_and_tsx() {
    let ts = r#"export interface Payable { total(): number; currency: string }
export class CheckoutService implements Payable {
  currency = "EUR";
  constructor(private cart: Cart) {}
  total(): number { return 0 }
  place(): Order { return new Order() }
}
export enum Status { Open, Closed }
export type Id = string;
export function formatPrice(n: number): string { return `${n}` }
export const MAX_ITEMS = 50;
export const handler = () => 1;
namespace Shop { export function open() {} }
"#;
    let found = index("src/checkout.ts", ts);
    has(
        &found,
        &[
            "interface Payable",
            "method Payable.total",
            "field Payable.currency",
            "class CheckoutService",
            "field CheckoutService.currency",
            "constructor CheckoutService.constructor",
            "method CheckoutService.place",
            "enum Status",
            "enum_member Status.Open",
            "type_alias Id",
            "function formatPrice",
            "variable MAX_ITEMS",
            "function handler",
            "module Shop",
            "function Shop.open",
        ],
    );
    let tsx = "export function Card(props: { title: string }) { return <div>{props.title}</div> }\nexport class Panel {}\n";
    has(
        &index("src/Card.tsx", tsx),
        &["function Card", "class Panel"],
    );
}

#[test]
fn php() {
    let found = index(
        "src/Checkout.php",
        r#"<?php
namespace App\Billing;

const VERSION = "1.0";

interface Payable { public function total(): int; }

trait Loggable { public function log(string $m): void {} }

enum Status { case Open; case Closed; }

class Checkout implements Payable {
    use Loggable;
    const TAX = 21;
    private int $subtotal = 0;
    public function __construct(int $subtotal) { $this->subtotal = $subtotal; }
    public function total(): int { return $this->subtotal; }
}

function format_price(int $n): string { return (string) $n; }
"#,
    );
    has(
        &found,
        &[
            "module App\\Billing",
            "constant VERSION",
            "interface Payable",
            "method Payable.total",
            "trait Loggable",
            "method Loggable.log",
            "enum Status",
            "enum_member Status.Open",
            "class Checkout",
            "constant Checkout.TAX",
            "field Checkout.subtotal",
            "constructor Checkout.__construct",
            "method Checkout.total",
            "function format_price",
        ],
    );
}

#[test]
fn python() {
    let found = index(
        "src/shop/service.py",
        r#"from shop.gateways import PaymentGateway

TAX_RATE = 25

class CheckoutService:
    retries: int = 3

    def __init__(self, gateway: PaymentGateway) -> None:
        self.gateway = gateway

    @staticmethod
    def checkout(order) -> str:
        return ""

def with_tax(amount: int) -> int:
    return amount
"#,
    );
    has(
        &found,
        &[
            "constant TAX_RATE",
            "class CheckoutService",
            "field CheckoutService.retries",
            "constructor CheckoutService.__init__",
            "method CheckoutService.checkout",
            "function with_tax",
        ],
    );
}

#[test]
fn go() {
    let found = index(
        "pkg/shop/cart.go",
        r#"package shop

const MaxItems = 50

var registry = map[string]*Cart{}

type Priced interface {
	Price() int64
}

type Cart struct {
	Items []Item
	owner string
}

type Stack[T any] struct{ items []T }

func NewCart() *Cart { return &Cart{} }

func (c *Cart) Total() int64 { return 0 }

func (s *Stack[T]) Push(v T) { s.items = append(s.items, v) }
"#,
    );
    has(
        &found,
        &[
            "constant MaxItems",
            "variable registry",
            "interface Priced",
            "method Priced.Price",
            "struct Cart",
            "field Cart.Items",
            "field Cart.owner",
            "struct Stack",
            "function NewCart",
            "method Cart.Total",
            "method Stack.Push",
        ],
    );
}

#[test]
fn rust() {
    let text = r#"pub mod shop {
    pub const MAX_ITEMS: usize = 50;
    pub static NAME: &str = "shop";
    pub struct Cart { pub items: Vec<Item> }
    pub enum Status { Open, Closed }
    pub trait Priced { fn price(&self) -> u64; }
    impl Cart {
        pub fn total(&self) -> u64 { 0 }
    }
    impl Priced for Cart { fn price(&self) -> u64 { 1 } }
    pub fn checkout(cart: &Cart) {}
    macro_rules! shout { () => {} }
}
"#;
    let found = index("src/lib.rs", text);
    has(
        &found,
        &[
            "module shop",
            "constant shop.MAX_ITEMS",
            "constant shop.NAME",
            "struct shop.Cart",
            "field shop.Cart.items",
            "enum shop.Status",
            "enum_member shop.Status.Open",
            "trait shop.Priced",
            "method shop.Priced.price",
            "method shop.Cart.total",
            "function shop.checkout",
            "macro shop.shout",
        ],
    );
    // Name positions are 0-based lines and characters.
    let lang = indexed_language("src/lib.rs").unwrap();
    let file = FileSymbols::extract(lang, text);
    let total = file.iter().find(|s| s.name() == "total").unwrap();
    assert_eq!(
        (total.start(), total.end()),
        (Pos::new(7, 15), Pos::new(7, 20))
    );
    assert_eq!(total.lines(), (7, 7));
}
