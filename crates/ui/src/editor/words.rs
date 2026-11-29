// SPDX-License-Identifier: Apache-2.0

//! Word completion (#196), the syntax layer's half of the completion menu
//! (#504, [`super::completion`]).
//!
//! The identifiers of the buffer, its symbol names first, then the words of
//! every other open editor. No language server is involved: with the
//! file's language server on, these come after the server's items, under a
//! "Words" label. The answer is built synchronously from the text, so the
//! menu never waits and never flickers between two lists. Candidates are
//! ranked by a small fuzzy score: a prefix first, then word starts (`fB` for
//! `fooBar`), then any subsequence; symbols and the current buffer break ties.

use std::cell::Cell;
use std::rc::Rc;

use coqo_syntax::Document;
use gpui_kit::{App, Context, Global, WeakEntity};

use super::CodeEditor;

/// The fewest characters typed before words are offered.
pub(super) const MIN_PREFIX: usize = 2;
/// The most words offered.
const MAX_ITEMS: usize = 30;
/// Buffers above this size are not scanned.
const MAX_BYTES: usize = 1_000_000;

/// The words of one text: its identifiers, and the symbol names among them.
#[derive(Default, Debug)]
pub(super) struct WordSet {
    pub words: Vec<Rc<str>>,
    pub symbols: Vec<Rc<str>>,
}

impl WordSet {
    /// The set of a parsed document.
    pub(super) fn of_document(doc: &Document) -> Self {
        let mut symbols: Vec<Rc<str>> = Vec::new();
        for symbol in doc.symbols() {
            if !symbols.iter().any(|s| **s == *symbol.name) {
                symbols.push(symbol.name.as_str().into());
            }
        }
        Self {
            words: doc.identifiers().into_iter().map(Into::into).collect(),
            symbols,
        }
    }

    /// The set of plain text: every identifier-like token.
    pub(super) fn of_text(text: &str) -> Self {
        let mut seen = std::collections::HashSet::new();
        let mut words: Vec<Rc<str>> = Vec::new();
        for token in text.split(|c: char| !is_word(c)) {
            if token.chars().count() >= MIN_PREFIX
                && !token.starts_with(|c: char| c.is_ascii_digit())
                && seen.insert(token)
            {
                words.push(token.into());
            }
        }
        Self {
            words,
            symbols: Vec::new(),
        }
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Word completion's switch.
#[derive(Default)]
pub(super) struct Shared {
    on: Cell<bool>,
}

/// The editors with word completion, for the words of the open buffers.
#[derive(Default)]
struct OpenEditors(Vec<WeakEntity<CodeEditor>>);

impl Global for OpenEditors {}

impl CodeEditor {
    /// Complete words (identifiers of this buffer and the other open ones)
    /// while typing, with or without a language server. Either way the
    /// buffer's own words stay available to the other editors.
    pub fn set_word_completion(&mut self, on: bool, cx: &mut Context<Self>) {
        let me = cx.entity();
        let open = cx.default_global::<OpenEditors>();
        open.0.retain(|w| w.upgrade().is_some());
        if !open.0.iter().any(|w| w.entity_id() == me.entity_id()) {
            open.0.push(me.downgrade());
        }
        self.words.on.set(on);
        if !on {
            self.close_completions(cx);
        }
    }

    /// Whether word completion is on.
    pub fn has_word_completion(&self) -> bool {
        self.words.on.get()
    }

    pub(super) fn words_enabled(&self) -> bool {
        self.words.on.get()
    }

    /// The words that complete `prefix`, best first: this buffer's and the
    /// other open editors'. `prefix` itself is not offered.
    pub(super) fn words_for(&self, prefix: &str, cx: &Context<Self>) -> Vec<String> {
        if prefix.starts_with(|c: char| c.is_ascii_digit()) {
            return Vec::new();
        }
        let me = cx.entity_id();
        let mut candidates: Vec<Candidate> = Vec::new();
        if let Some(here) = self.buffer_words(cx) {
            collect(&mut candidates, &here, true);
        }
        if let Some(open) = cx.try_global::<OpenEditors>() {
            for weak in &open.0 {
                if weak.entity_id() == me {
                    continue;
                }
                if let Some(set) = weak.upgrade().and_then(|e| e.read(cx).buffer_words(cx)) {
                    collect(&mut candidates, &set, false);
                }
            }
        }
        rank(prefix, candidates)
    }

    /// The words of this buffer, for other editors' completion.
    fn buffer_words(&self, cx: &App) -> Option<Rc<WordSet>> {
        if self.state.read(cx).text().len() > MAX_BYTES {
            return None;
        }
        Some(self.word_set(cx))
    }
}

/// A word, and where it came from.
#[derive(Debug)]
pub(super) struct Candidate {
    word: Rc<str>,
    symbol: bool,
    here: bool,
}

/// Add the words of `set` to `out`, each word once (its best origin wins).
pub(super) fn collect(out: &mut Vec<Candidate>, set: &WordSet, here: bool) {
    let mut add = |word: &Rc<str>, symbol: bool| {
        match out.iter_mut().find(|c| c.word == *word) {
            Some(c) => {
                c.symbol |= symbol;
                c.here |= here;
            }
            None => out.push(Candidate {
                word: word.clone(),
                symbol,
                here,
            }),
        };
    };
    for word in &set.words {
        add(word, false);
    }
    for word in &set.symbols {
        add(word, true);
    }
}

/// The candidates that match `prefix`, best first, at most [`MAX_ITEMS`].
/// `prefix` itself is not offered.
pub(super) fn rank(prefix: &str, candidates: Vec<Candidate>) -> Vec<String> {
    let mut scored: Vec<(i32, Candidate)> = candidates
        .into_iter()
        .filter(|c| *c.word != *prefix)
        .filter_map(|c| {
            let mut score = fuzzy(prefix, &c.word)?;
            if c.symbol {
                score += 50;
            }
            if c.here {
                score += 25;
            }
            Some((score, c))
        })
        .collect();
    scored.sort_by(|(a, ca), (b, cb)| {
        b.cmp(a)
            .then(ca.word.len().cmp(&cb.word.len()))
            .then(ca.word.cmp(&cb.word))
    });
    scored
        .into_iter()
        .take(MAX_ITEMS)
        .map(|(_, c)| c.word.to_string())
        .collect()
}

/// How well `query` matches `word`: `None` when it doesn't. A prefix beats
/// word-start matches (`fB` for `fooBar`), which beat a plain subsequence.
pub(super) fn fuzzy(query: &str, word: &str) -> Option<i32> {
    if word.starts_with(query) {
        return Some(1000);
    }
    let q: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let w: Vec<char> = word.chars().collect();
    let lower: Vec<char> = word.chars().flat_map(char::to_lowercase).collect();
    if lower.len() >= q.len() && lower[..q.len()] == q[..] {
        return Some(900);
    }
    // A greedy subsequence match, preferring word starts.
    let mut score = 100;
    let mut at = 0;
    let mut previous: Option<usize> = None;
    for qc in &q {
        let found = (at..lower.len()).find(|&i| lower[i] == *qc)?;
        let boundary = found == 0
            || matches!(w.get(found - 1), Some('_' | '-' | '$'))
            || (w.get(found).is_some_and(|c| c.is_uppercase())
                && w.get(found - 1).is_some_and(|c| c.is_lowercase()));
        if boundary {
            score += 30;
        }
        if previous.is_some_and(|p| p + 1 == found) {
            score += 15;
        }
        score -= (found - at).min(10) as i32;
        previous = Some(found);
        at = found + 1;
    }
    Some(score + 10 - (w.len().saturating_sub(q.len())).min(10) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str], symbols: &[&str], here: bool) -> WordSet {
        let _ = here;
        WordSet {
            words: list.iter().map(|w| (*w).into()).collect(),
            symbols: symbols.iter().map(|w| (*w).into()).collect(),
        }
    }

    fn ranked(prefix: &str, here: &WordSet, other: &WordSet) -> Vec<String> {
        let mut c = Vec::new();
        collect(&mut c, here, true);
        collect(&mut c, other, false);
        rank(prefix, c)
    }

    #[test]
    fn a_prefix_beats_word_starts_beats_a_subsequence() {
        let here = words(&["fooBar", "frobnicate", "format", "xfoo"], &[], true);
        let got = ranked("fo", &here, &WordSet::default());
        assert_eq!(got, ["fooBar", "format", "frobnicate", "xfoo"]);
        let got = ranked("fB", &here, &WordSet::default());
        assert_eq!(got.first().map(String::as_str), Some("fooBar"));
    }

    #[test]
    fn symbols_come_first_among_equals_and_the_prefix_itself_is_left_out() {
        let here = words(&["total_a", "total_b", "total"], &["total_b"], true);
        let got = ranked("total", &here, &WordSet::default());
        assert_eq!(got, ["total_b", "total_a"]);
    }

    #[test]
    fn other_buffers_add_words() {
        let here = words(&["alpha"], &[], true);
        let other = words(&["alpine", "alpha"], &[], false);
        assert_eq!(ranked("alp", &here, &other), ["alpha", "alpine"]);
    }

    #[test]
    fn plain_text_words_are_identifiers_of_two_or_more_characters() {
        let set = WordSet::of_text("let a = foo_bar + 42 - foo_bar; $x");
        let got: Vec<&str> = set.words.iter().map(|w| &**w).collect();
        assert_eq!(got, ["let", "foo_bar", "$x"]);
    }
}
