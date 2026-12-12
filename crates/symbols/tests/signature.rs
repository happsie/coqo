// SPDX-License-Identifier: Apache-2.0

//! The index's definitions have signatures (#1271); the rules are tested per
//! language in `coqo-syntax`.

use coqo_symbols::{FileSymbols, indexed_language, signature, signatures};
use coqo_syntax::Document;

#[test]
fn an_indexed_definition_has_its_signature() {
    for (path, text, name, expected) in [
        (
            "a.rs",
            "pub fn go(a: i32) -> u8 { 1 }",
            "go",
            "pub fn go(a: i32) -> u8",
        ),
        (
            "a.ts",
            "export function go(a: number): void {}",
            "go",
            "export function go(a: number): void",
        ),
        (
            "a.tsx",
            "const go = (a: number) => <i />;",
            "go",
            "const go = (a: number)",
        ),
        (
            "a.js",
            "function go(a, b = 1) {}",
            "go",
            "function go(a, b = 1)",
        ),
        (
            "A.java",
            "class A { public int go(int a) { return a; } }",
            "go",
            "public int go(int a)",
        ),
        (
            "a.kt",
            "class A { fun go(a: Int): Int = a }",
            "go",
            "fun go(a: Int): Int",
        ),
        (
            "a.go",
            "package a\nfunc Go(a int) error { return nil }",
            "Go",
            "func Go(a int) error",
        ),
        (
            "a.php",
            "<?php\nclass A { public function go(int $a): int { return 1; } }",
            "go",
            "public function go(int $a): int",
        ),
    ] {
        let language = indexed_language(path).unwrap();
        let doc = Document::new(language, text);
        let file = FileSymbols::from_document(&doc);
        let entry = file
            .iter()
            .find(|s| s.name() == name)
            .unwrap_or_else(|| panic!("{path}"));
        assert_eq!(signature(&doc, &entry).as_deref(), Some(expected), "{path}");
        let all = signatures(&doc);
        assert!(
            all.iter()
                .any(|(s, sig)| s.name == name && sig.as_deref() == Some(expected))
        );
    }
}

#[test]
fn python_has_no_signatures_yet() {
    let doc = Document::new(indexed_language("a.py").unwrap(), "def go(a):\n    pass\n");
    let file = FileSymbols::from_document(&doc);
    let entry = file.iter().find(|s| s.name() == "go").unwrap();
    assert_eq!(signature(&doc, &entry), None);
}
