// SPDX-License-Identifier: Apache-2.0

//! A definition's signature (#1271), for the index's definitions.
//!
//! The signature is computed on demand from the file's text, with the
//! definition's syntax node; the saved index does not hold it. The rules per
//! language are in `coqo-syntax`'s `signature` module and
//! [`Document::signature`].

use coqo_syntax::{Document, Symbol};

use crate::file::SymbolRef;

/// The signature of the indexed definition `symbol`, found in `doc` (the
/// parse of the text the index entry was made from): its declaration without
/// its body, whitespace normalised, so two spellings of one declaration are
/// equal and a changed parameter or return type is not. `None` when the
/// language has no signature rules (Python) or `doc` no longer holds the
/// definition.
pub fn signature(doc: &Document, symbol: &SymbolRef<'_>) -> Option<String> {
    let found = definition(doc, symbol)?;
    doc.signature(&found)
}

/// The syntax-layer symbol of `doc` that the index entry `symbol` stands
/// for: the same name, kind, container and first line.
pub fn definition(doc: &Document, symbol: &SymbolRef<'_>) -> Option<Symbol> {
    let (first, _) = symbol.lines();
    doc.symbols().into_iter().find(|s| {
        s.name == symbol.name()
            && s.kind == symbol.kind()
            && s.start_line == first as usize
            && s.container
                .iter()
                .map(String::as_str)
                .eq(symbol.container())
    })
}

/// Every definition of `doc` with its signature, in document order.
pub fn signatures(doc: &Document) -> Vec<(Symbol, Option<String>)> {
    doc.symbols()
        .into_iter()
        .map(|s| {
            let sig = doc.signature(&s);
            (s, sig)
        })
        .collect()
}
