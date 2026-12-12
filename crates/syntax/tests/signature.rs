// SPDX-License-Identifier: Apache-2.0

//! Signatures (#1271): per language, a function or method, a type, two
//! spellings of the same declaration that compare equal, and a changed
//! parameter type that compares different.

use coqo_syntax::{Document, Language};

/// The signature of the first symbol called `name` in `text` (a file called
/// `path`).
fn sig(path: &str, text: &str, name: &str) -> String {
    let doc = Document::new(Language::for_path(path).expect("a language"), text);
    let symbol = doc
        .symbols()
        .into_iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no symbol {name} in {text}"));
    doc.signature(&symbol)
        .unwrap_or_else(|| panic!("no signature for {name}"))
}

#[track_caller]
fn same(path: &str, a: &str, b: &str, name: &str) {
    assert_eq!(sig(path, a, name), sig(path, b, name), "{a}\n---\n{b}");
}

#[track_caller]
fn differ(path: &str, a: &str, b: &str, name: &str) {
    assert_ne!(sig(path, a, name), sig(path, b, name), "{a}\n---\n{b}");
}

#[test]
fn rust() {
    let p = "a.rs";
    let f = "/// Docs.\n#[inline]\npub(crate) async fn go<'a, T: Into<String>>(x: &'a T, y: i32) -> Result<(), E>\nwhere T: Send,\n{\n    body();\n}";
    assert_eq!(
        sig(p, f, "go"),
        "pub(crate) async fn go<'a, T: Into<String>>(x: &'a T, y: i32) -> Result<(), E> where T: Send"
    );
    // A trait method has no body; a type is its header; a field its type.
    let t = "pub trait Tr: Sized { fn f(&self) -> i32; }\nstruct S<T> where T: Clone { pub a: Vec<T>, b: Box<dyn Iterator<Item = u8>> }\npub const X: u32 = 5;";
    assert_eq!(sig(p, t, "f"), "fn f(&self) -> i32");
    assert_eq!(sig(p, t, "Tr"), "pub trait Tr: Sized");
    assert_eq!(sig(p, t, "S"), "struct S<T> where T: Clone");
    assert_eq!(sig(p, t, "a"), "pub a: Vec<T>");
    assert_eq!(sig(p, t, "b"), "b: Box<dyn Iterator<Item = u8>>");
    assert_eq!(sig(p, t, "X"), "pub const X: u32");
    // Formatting, comments, attributes and the body do not matter.
    same(
        p,
        "fn f(a: i32,\n  b: &str,\n) -> bool { true }",
        "#[test] // c\nfn f ( a : i32 , b : & str ) -> bool\n{ /* x */ false }",
        "f",
    );
    differ(p, "fn f(a: i32) {}", "fn f(a: i64) {}", "f");
    differ(p, "fn f() -> i32 {}", "fn f() -> u32 {}", "f");
    differ(p, "pub fn f() {}", "fn f() {}", "f");
    differ(p, "struct S { a: i32 }", "struct S<T> { a: i32 }", "S");
    assert_eq!(
        sig(p, "enum E { A = 1, B(i32), C { x: i32 } }", "B"),
        "B(i32)"
    );
}

#[test]
fn typescript() {
    let p = "a.ts";
    let t = "export abstract class A<T> extends B implements C {\n  @dec() private readonly x: number = 5;\n  static async m(a?: string): Promise<void> {}\n  abstract n(): void;\n}\ninterface I { foo(a: number): string; bar: number }\nexport function h<T>(a: T): T { return a; }\nfunction ov(a: string): void;\nexport const f = (a: number = 1): string => 'x';\ntype T = { a: number };\nenum E { A = 1, B }";
    assert_eq!(
        sig(p, t, "A"),
        "export abstract class A<T> extends B implements C"
    );
    assert_eq!(sig(p, t, "x"), "private readonly x: number");
    assert_eq!(sig(p, t, "m"), "static async m(a?: string): Promise<void>");
    assert_eq!(sig(p, t, "n"), "abstract n(): void");
    assert_eq!(sig(p, t, "I"), "interface I");
    assert_eq!(sig(p, t, "foo"), "foo(a: number): string");
    assert_eq!(sig(p, t, "bar"), "bar: number");
    assert_eq!(sig(p, t, "h"), "export function h<T>(a: T): T");
    assert_eq!(sig(p, t, "ov"), "function ov(a: string): void");
    assert_eq!(sig(p, t, "f"), "export const f = (a: number = 1): string");
    assert_eq!(sig(p, t, "T"), "type T = {}");
    assert_eq!(sig(p, t, "B"), "B");
    same(
        p,
        "function f(a: number, b: string): void { return; }",
        "// c\nfunction f(\n  a: number,\n  b: string,\n): void {}",
        "f",
    );
    same(
        p,
        "class A { @a() @b() m(): void {} }",
        "class A { @b() @a() m(): void {} }",
        "m",
    );
    differ(
        p,
        "function f(a: number) {}",
        "function f(a: string) {}",
        "f",
    );
    differ(
        p,
        "const f = (a: number) => a;",
        "const f = (a: string) => a;",
        "f",
    );
}

#[test]
fn tsx_and_javascript() {
    let tsx = "export function Button({ label }: { label: string }): JSX.Element { return <b>{label}</b>; }";
    assert_eq!(
        sig("a.tsx", tsx, "Button"),
        "export function Button({ label }: { label: string }): JSX.Element"
    );
    differ(
        "a.tsx",
        tsx,
        "export function Button({ label }: { label: number }): JSX.Element { return <b/>; }",
        "Button",
    );
    let js = "export default class Foo extends Bar {\n  static x = 5;\n  constructor(a, b = 2) { super(); }\n  async *gen(a) {}\n}\nexport const arrow = async (a, { b }) => a;\nfunction* g(a, b = [1, 2]) {}";
    assert_eq!(
        sig("a.js", js, "Foo"),
        "export default class Foo extends Bar"
    );
    assert_eq!(sig("a.js", js, "constructor"), "constructor(a, b = 2)");
    assert_eq!(sig("a.js", js, "gen"), "async *gen(a)");
    assert_eq!(
        sig("a.js", js, "arrow"),
        "export const arrow = async (a, { b })"
    );
    same(
        "a.js",
        "function f(a,b){}",
        "function f ( a , b ) { x(); }",
        "f",
    );
    differ("a.js", "function f(a, b) {}", "function f(a, c) {}", "f");
    differ("a.js", "function f(a) {}", "function f(a = 1) {}", "f");
}

#[test]
fn java() {
    let p = "A.java";
    let t = "public class A<T> extends B implements C {\n    @Override public static final int X = 5;\n    @Deprecated protected synchronized <U> List<U> m(final int a, String... b) throws IOException { return null; }\n    A(int a) { }\n    interface I { void h(); }\n    enum E { ONE(1), TWO }\n    record R(int a, String b) { }\n}";
    assert_eq!(
        sig(p, t, "A").as_str(),
        "public class A<T> extends B implements C"
    );
    assert_eq!(sig(p, t, "X"), "final public static int X");
    assert_eq!(
        sig(p, t, "m"),
        "protected synchronized <U> List<U> m(final int a, String ...b) throws IOException"
    );
    assert_eq!(sig(p, t, "h"), "void h()");
    assert_eq!(sig(p, t, "I"), "interface I");
    assert_eq!(sig(p, t, "ONE"), "ONE");
    assert_eq!(sig(p, t, "R"), "record R(int a, String b)");
    // Modifier and annotation order mean nothing; formatting neither.
    same(
        p,
        "class A { public static void f(int a) { } }",
        "class A {\n  @Foo @Bar\n  static public void f(\n int a) { }\n}",
        "f",
    );
    differ(
        p,
        "class A { void f(int a) {} }",
        "class A { void f(long a) {} }",
        "f",
    );
    differ(
        p,
        "class A { void f() {} }",
        "class A { void f() throws E {} }",
        "f",
    );
}

#[test]
fn kotlin() {
    let p = "a.kt";
    let t = "const val MAX = 5\nval x: Int = 3\nclass A<T>(val a: Int = 1, b: String) : Base(), I where T : Any {\n    var p: Int = 2\n    @Ann private fun f(a: Int = 1): String = \"x\"\n    fun g(x: Int) { }\n    constructor(a: Int) : this(a, \"\") { }\n}\ninterface I { fun h(): Int }\nenum class E { ONE(1), TWO }";
    assert_eq!(sig(p, t, "MAX"), "const val MAX");
    assert_eq!(sig(p, t, "x"), "val x: Int");
    assert_eq!(
        sig(p, t, "A"),
        "class A<T>(val a: Int = 1, b: String): Base(), I where T: Any"
    );
    assert_eq!(sig(p, t, "p"), "var p: Int");
    assert_eq!(sig(p, t, "f"), "private fun f(a: Int = 1): String");
    assert_eq!(sig(p, t, "g"), "fun g(x: Int)");
    assert_eq!(sig(p, t, "constructor"), "constructor(a: Int)");
    assert_eq!(sig(p, t, "h"), "fun h(): Int");
    assert_eq!(sig(p, t, "E"), "enum class E");
    assert_eq!(sig(p, t, "ONE"), "ONE");
    same(
        p,
        "class A { fun f(a: Int): Int = a + 1 }",
        "class A {\n  // c\n  fun f(\n    a: Int,\n  ): Int {\n    return a + 1\n  }\n}",
        "f",
    );
    same(
        p,
        "class A { private override fun f() {} }",
        "class A { override private fun f() {} }",
        "f",
    );
    differ(
        p,
        "class A { fun f(a: Int) {} }",
        "class A { fun f(a: Long) {} }",
        "f",
    );
}

#[test]
fn go() {
    let p = "a.go";
    let t = "package a\nconst X int = 5\nvar Y = 3\ntype S[T any] struct { A int `json:\"a\"`; B string }\ntype I interface { M(a int) error }\ntype Al = []int\nfunc (s *S[T]) Get(a int, b ...string) (int, error) { return 1, nil }\nfunc Top[T any](a T) T { return a }";
    assert_eq!(sig(p, t, "X"), "const X int");
    assert_eq!(sig(p, t, "Y"), "var Y");
    assert_eq!(sig(p, t, "S"), "type S[T any] struct");
    assert_eq!(sig(p, t, "A"), "A int `json:\"a\"`");
    assert_eq!(sig(p, t, "I"), "type I interface");
    assert_eq!(sig(p, t, "M"), "M(a int) error");
    assert_eq!(sig(p, t, "Al"), "type Al = []int");
    assert_eq!(
        sig(p, t, "Get"),
        "func (s *S[T]) Get(a int, b ...string) (int, error)"
    );
    assert_eq!(sig(p, t, "Top"), "func Top[T any](a T) T");
    same(
        p,
        "package a\nfunc F(a int, b string) error { return nil }",
        "package a\n// c\nfunc F(\n\ta int,\n\tb string,\n) error {\n\treturn nil\n}",
        "F",
    );
    differ(
        p,
        "package a\nfunc F(a int) {}",
        "package a\nfunc F(a int64) {}",
        "F",
    );
    differ(
        p,
        "package a\ntype T struct{ x int }",
        "package a\ntype T[K any] struct{ x int }",
        "T",
    );
}

#[test]
fn php() {
    let p = "a.php";
    let t = "<?php\nabstract class C extends D implements E {\n    #[Attr]\n    public static int $x = 5, $y;\n    const K = 1;\n    final public function f(int $a = 1, ?string ...$r): ?int { return 1; }\n    abstract protected function g(): void;\n}\nenum Suit: string { case H = 'h'; }\nfunction top(int $a): int { return $a; }\nnamespace A\\B;";
    assert_eq!(sig(p, t, "C"), "abstract class C extends D implements E");
    assert_eq!(sig(p, t, "x"), "public static int $x");
    assert_eq!(sig(p, t, "y"), "public static int $y");
    assert_eq!(sig(p, t, "K"), "const K");
    assert_eq!(
        sig(p, t, "f"),
        "final public function f(int $a = 1, ?string ...$r): ?int"
    );
    assert_eq!(sig(p, t, "g"), "abstract protected function g(): void");
    assert_eq!(sig(p, t, "Suit"), "enum Suit: string");
    assert_eq!(sig(p, t, "H"), "H");
    assert_eq!(sig(p, t, "top"), "function top(int $a): int");
    same(
        p,
        "<?php\nclass A { public static function f(int $a): int { return 1; } }",
        "<?php\nclass A {\n  #[X] #[Y]\n  static public function f(\n    int $a,\n  ): int { return 2; }\n}",
        "f",
    );
    differ(
        p,
        "<?php\nfunction f(int $a) {}",
        "<?php\nfunction f(string $a) {}",
        "f",
    );
}

#[test]
fn languages_without_signatures_say_so() {
    for (path, text) in [("a.py", "def f(a):\n    pass\n"), ("a.json", "{\"k\": 1}")] {
        let doc = Document::new(Language::for_path(path).unwrap(), text);
        for s in doc.symbols() {
            assert_eq!(doc.signature(&s), None, "{path}");
        }
    }
}
