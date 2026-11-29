// SPDX-License-Identifier: Apache-2.0

//! Searching the index by name.
//!
//! The query is a fuzzy pattern over the name ([`crate::fuzzy`]). A query
//! with a separator (`.`, `::`, `#` or `->`) matches its last part against
//! the name and the rest against the container path: `Checkout.place`
//! finds `place` in `CheckoutService`, `Checkout.` every member of it.
//!
//! Every symbol is scored on a few threads (above [`PARALLEL_FROM`]
//! symbols); a name missing one of the query's letters is skipped by a bit
//! mask before any scoring. The best `limit` are kept, ranked by score,
//! then shorter names, then kind (types, then functions, then the rest),
//! then file and position. The matched positions are worked out only for
//! those.

use std::collections::HashSet;
use std::sync::Arc;

use coqo_syntax::SymbolKind;

use crate::file::{FileSymbols, SymbolRef, is_searchable, kind_bit};
use crate::fuzzy::{Matcher, Pattern};
use crate::index::FileKey;

/// Below this many symbols, one thread searches them all.
pub const PARALLEL_FROM: usize = 150_000;
/// At most this many threads search one query.
const MAX_THREADS: usize = 8;

/// A path filter: whether a file's symbols take part.
pub type PathFilter<'a> = &'a (dyn Fn(&FileKey) -> bool + Sync);

/// What to look for.
#[derive(Clone, Copy)]
pub struct SearchQuery<'a> {
    /// The query (see the module docs).
    pub query: &'a str,
    /// The kinds to keep, as a set of [`kind_bit`]s; 0 keeps every kind.
    pub kinds: u32,
    /// Only files this keeps.
    pub path: Option<PathFilter<'a>>,
    /// How many to return.
    pub limit: usize,
}

impl std::fmt::Debug for SearchQuery<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchQuery")
            .field("query", &self.query)
            .field("kinds", &self.kinds)
            .field("path", &self.path.is_some())
            .field("limit", &self.limit)
            .finish()
    }
}

impl<'a> SearchQuery<'a> {
    /// `query`, every kind, every file, `limit` results.
    pub fn new(query: &'a str, limit: usize) -> Self {
        Self {
            query,
            kinds: 0,
            path: None,
            limit,
        }
    }

    /// Only these kinds.
    pub fn kinds(mut self, kinds: impl IntoIterator<Item = SymbolKind>) -> Self {
        self.kinds = kinds.into_iter().fold(0, |set, k| set | kind_bit(k));
        self
    }
}

/// One symbol found.
#[derive(Clone, Debug)]
pub struct Hit {
    /// Its file.
    pub file: FileKey,
    /// Its file's symbols.
    pub symbols: Arc<FileSymbols>,
    /// Its place in them.
    pub index: usize,
    /// How well it matched: higher is better, comparable within one search.
    pub score: i32,
    /// Byte offsets in the name of the matched characters.
    pub positions: Vec<u32>,
    /// It comes from an open buffer's text rather than the file on disk.
    pub unsaved: bool,
}

impl Hit {
    /// The symbol.
    pub fn symbol(&self) -> SymbolRef<'_> {
        self.symbols
            .get(self.index)
            .expect("a hit's index is valid")
    }
}

/// What a search found.
#[derive(Debug, Default)]
pub struct SearchOutcome {
    /// The best matches, best first.
    pub hits: Vec<Hit>,
    /// How many symbols matched in all.
    pub total: usize,
    /// How many symbols were looked at.
    pub searched: usize,
}

/// The query split into the name and container patterns.
#[derive(Debug, Clone)]
pub(crate) struct Parsed {
    pub name: Pattern,
    pub container: Option<Pattern>,
}

pub(crate) fn parse(query: &str) -> Parsed {
    let q = query.trim();
    let split = ["::", "->", ".", "#"]
        .iter()
        .filter_map(|sep| q.rfind(sep).map(|at| (at, sep.len())))
        .max_by_key(|(at, _)| *at);
    match split {
        Some((at, len)) if at > 0 => Parsed {
            name: Pattern::new(&q[at + len..]),
            container: Some(Pattern::new(&q[..at])),
        },
        Some((0, len)) => Parsed {
            name: Pattern::new(&q[len..]),
            container: None,
        },
        _ => Parsed {
            name: Pattern::new(q),
            container: None,
        },
    }
}

/// How [`search`] would score a symbol from elsewhere (a language
/// server's) for `query`, so the two rank together: the score and the
/// matched byte offsets in `name`, or `None` if it does not match.
pub fn rescore(
    query: &str,
    name: &str,
    container: &[String],
    kind: SymbolKind,
) -> Option<(i32, Vec<u32>)> {
    let parsed = parse(query);
    let mut m = Matcher::default();
    let mut positions = Vec::new();
    let mut score = m.score(&parsed.name, name, Some(&mut positions))?;
    if let Some(cp) = &parsed.container {
        score += m.score(cp, &container.join("."), None)? / 2;
    }
    Some((score + kind_rank(kind).0, positions))
}

/// Types first, then callables, then the rest: a small tie-breaking bonus
/// and the rank after the score and the name's length.
fn kind_rank(kind: SymbolKind) -> (i32, u8) {
    use SymbolKind as K;
    match kind {
        K::Class | K::Interface | K::Trait | K::Struct | K::Enum => (6, 0),
        K::TypeAlias => (5, 1),
        K::Function | K::Method | K::Constructor | K::Macro => (4, 2),
        K::Module => (3, 3),
        K::Constant => (2, 4),
        K::Field | K::EnumMember => (1, 5),
        _ => (0, 6),
    }
}

/// A candidate: what ranks it, and where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Candidate {
    score: i32,
    name_len: u32,
    kind_rank: u8,
    /// Index into the combined file list.
    file: u32,
    symbol: u32,
}

impl Candidate {
    /// Best first.
    fn key(&self) -> (std::cmp::Reverse<i32>, u32, u8, u32, u32) {
        (
            std::cmp::Reverse(self.score),
            self.name_len,
            self.kind_rank,
            self.file,
            self.symbol,
        )
    }
}

struct Ranked {
    best: Vec<Candidate>,
    limit: usize,
    total: usize,
    searched: usize,
}

impl Ranked {
    fn new(limit: usize) -> Self {
        Self {
            best: Vec::new(),
            limit,
            total: 0,
            searched: 0,
        }
    }

    fn push(&mut self, c: Candidate) {
        self.total += 1;
        if self.limit == 0 {
            return;
        }
        self.best.push(c);
        if self.best.len() >= self.limit * 2 + 64 {
            self.trim();
        }
    }

    fn trim(&mut self) {
        if self.best.len() > self.limit {
            self.best
                .select_nth_unstable_by_key(self.limit - 1, Candidate::key);
            self.best.truncate(self.limit);
        }
    }

    fn merge(&mut self, other: Ranked) {
        self.total += other.total;
        self.searched += other.searched;
        self.best.extend(other.best);
        self.trim();
    }
}

/// Search `snapshot`, with `overlay` (open buffers' symbols) taking the place
/// of the same files in it.
pub fn search(
    snapshot: &[(FileKey, Arc<FileSymbols>)],
    overlay: &[(FileKey, Arc<FileSymbols>)],
    q: &SearchQuery<'_>,
) -> SearchOutcome {
    let parsed = parse(q.query);
    if parsed.name.is_empty() && parsed.container.as_ref().is_none_or(Pattern::is_empty) {
        return SearchOutcome::default();
    }
    let shadowed: HashSet<&FileKey> = overlay.iter().map(|(k, _)| k).collect();
    // The combined list: the overlay first, then the rest of the snapshot.
    let files: Vec<(&FileKey, &Arc<FileSymbols>, bool)> = overlay
        .iter()
        .map(|(k, f)| (k, f, true))
        .chain(
            snapshot
                .iter()
                .filter(|(k, _)| !shadowed.contains(k))
                .map(|(k, f)| (k, f, false)),
        )
        .filter(|(k, _, _)| q.path.is_none_or(|keep| keep(k)))
        .collect();
    let total_symbols: usize = files.iter().map(|(_, f, _)| f.len()).sum();
    let threads = if total_symbols < PARALLEL_FROM {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(MAX_THREADS)
    };
    let scan = |range: std::ops::Range<usize>| -> Ranked {
        let mut ranked = Ranked::new(q.limit);
        let mut m = Matcher::default();
        for fi in range {
            let (_, file, _) = files[fi];
            for (si, s) in file.iter().enumerate() {
                ranked.searched += 1;
                let kind = s.kind();
                if !is_searchable(kind) || (q.kinds != 0 && q.kinds & kind_bit(kind) == 0) {
                    continue;
                }
                if parsed.name.mask & !s.mask() != 0 {
                    continue;
                }
                let Some(mut score) = m.score(&parsed.name, s.name(), None) else {
                    continue;
                };
                if let Some(cp) = &parsed.container {
                    let container = s.container_path(".");
                    match m.score(cp, &container, None) {
                        Some(c) => score += c / 2,
                        None => continue,
                    }
                }
                let (bonus, rank) = kind_rank(kind);
                ranked.push(Candidate {
                    score: score + bonus,
                    name_len: s.name().len() as u32,
                    kind_rank: rank,
                    file: fi as u32,
                    symbol: si as u32,
                });
            }
        }
        ranked
    };
    let mut ranked = if threads <= 1 {
        scan(0..files.len())
    } else {
        // Split by symbol count, so each thread gets a similar share.
        let per = total_symbols.div_ceil(threads);
        let mut ranges = Vec::new();
        let (mut start, mut acc) = (0, 0);
        for (i, (_, f, _)) in files.iter().enumerate() {
            acc += f.len();
            if acc >= per {
                ranges.push(start..i + 1);
                (start, acc) = (i + 1, 0);
            }
        }
        if start < files.len() {
            ranges.push(start..files.len());
        }
        std::thread::scope(|s| {
            let handles: Vec<_> = ranges
                .into_iter()
                .map(|r| {
                    let scan = &scan;
                    s.spawn(move || scan(r))
                })
                .collect();
            let mut all = Ranked::new(q.limit);
            for h in handles {
                all.merge(h.join().expect("a search thread panicked"));
            }
            all
        })
    };
    ranked.trim();
    ranked.best.sort_by_key(Candidate::key);
    let mut m = Matcher::default();
    let hits = ranked
        .best
        .iter()
        .map(|c| {
            let (key, file, unsaved) = files[c.file as usize];
            let mut positions = Vec::new();
            let name = file.get(c.symbol as usize).expect("valid").name();
            m.score(&parsed.name, name, Some(&mut positions));
            Hit {
                file: key.clone(),
                symbols: Arc::clone(file),
                index: c.symbol as usize,
                score: c.score,
                positions,
                unsaved,
            }
        })
        .collect();
    SearchOutcome {
        hits,
        total: ranked.total,
        searched: ranked.searched,
    }
}

/// Every symbol named exactly `name` (case-sensitive), searchable or not,
/// with the overlay taking the place of the same files in the snapshot.
pub fn exact(
    snapshot: &[(FileKey, Arc<FileSymbols>)],
    overlay: &[(FileKey, Arc<FileSymbols>)],
    name: &str,
    limit: usize,
) -> Vec<(FileKey, Arc<FileSymbols>, usize)> {
    let shadowed: HashSet<&FileKey> = overlay.iter().map(|(k, _)| k).collect();
    let mask = crate::file::char_mask(name.as_bytes());
    let mut out = Vec::new();
    let files = overlay
        .iter()
        .chain(snapshot.iter().filter(|(k, _)| !shadowed.contains(k)));
    for (key, file) in files {
        for (i, s) in file.iter().enumerate() {
            if s.mask() == mask && s.name() == name && s.kind() != SymbolKind::Impl {
                out.push((key.clone(), Arc::clone(file), i));
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::{FileSymbolsBuilder, Pos};

    fn file(lang: &'static str, syms: &[(&str, SymbolKind, &[&str])]) -> Arc<FileSymbols> {
        let mut b = FileSymbolsBuilder::new(lang);
        for (i, (n, k, c)) in syms.iter().enumerate() {
            b.push(
                n,
                *k,
                c.iter().copied(),
                Pos::new(i as u32, 0),
                Pos::new(i as u32, n.len() as u32),
                (i as u32, i as u32),
            );
        }
        Arc::new(b.finish())
    }

    fn names(out: &SearchOutcome) -> Vec<String> {
        out.hits
            .iter()
            .map(|h| {
                let s = h.symbol();
                format!("{}:{}", h.file.path, s.name())
            })
            .collect()
    }

    fn fixture() -> Vec<(FileKey, Arc<FileSymbols>)> {
        use SymbolKind as K;
        vec![
            (
                FileKey::new(0, "src/checkout.ts"),
                file(
                    "typescript",
                    &[
                        ("CheckoutService", K::Class, &[]),
                        ("place", K::Method, &["CheckoutService"]),
                        ("placeholder", K::Field, &["CheckoutService"]),
                    ],
                ),
            ),
            (
                FileKey::new(0, "src/cart.ts"),
                file(
                    "typescript",
                    &[
                        ("Cart", K::Class, &[]),
                        ("replace", K::Method, &["Cart"]),
                        ("place", K::Function, &[]),
                    ],
                ),
            ),
            (
                FileKey::new(0, "src/lib.rs"),
                file(
                    "rust",
                    &[
                        ("Cart", K::Impl, &[]),
                        ("checkout_session", K::Function, &[]),
                    ],
                ),
            ),
        ]
    }

    #[test]
    fn ranks_exact_then_prefix_then_fuzzy() {
        let snap = fixture();
        let out = search(&snap, &[], &SearchQuery::new("place", 10));
        assert_eq!(
            names(&out),
            [
                // Exact matches; a function and a method tie but for the
                // file's place in the list.
                "src/checkout.ts:place",
                "src/cart.ts:place",
                "src/checkout.ts:placeholder",
                "src/cart.ts:replace",
            ]
        );
        assert_eq!(out.total, 4);
        assert_eq!(out.hits[0].positions, [0, 1, 2, 3, 4]);
        // Humps and snake case.
        let out = search(&snap, &[], &SearchQuery::new("cs", 10));
        assert_eq!(
            names(&out)[..2],
            [
                "src/checkout.ts:CheckoutService",
                "src/lib.rs:checkout_session"
            ]
        );
        // `impl` blocks are not results.
        let out = search(&snap, &[], &SearchQuery::new("Cart", 10));
        assert_eq!(names(&out), ["src/cart.ts:Cart"]);
    }

    #[test]
    fn containers_kinds_paths_and_limits() {
        let snap = fixture();
        let out = search(&snap, &[], &SearchQuery::new("Checkout.place", 10));
        assert_eq!(
            names(&out),
            ["src/checkout.ts:place", "src/checkout.ts:placeholder"]
        );
        let out = search(&snap, &[], &SearchQuery::new("CheckoutService::", 10));
        assert_eq!(out.total, 2);
        let out = search(
            &snap,
            &[],
            &SearchQuery::new("place", 10).kinds([SymbolKind::Function]),
        );
        assert_eq!(names(&out), ["src/cart.ts:place"]);
        let only_checkout = |k: &FileKey| k.path.contains("checkout");
        let mut q = SearchQuery::new("place", 10);
        q.path = Some(&only_checkout);
        assert_eq!(search(&snap, &[], &q).total, 2);
        let out = search(&snap, &[], &SearchQuery::new("place", 1));
        assert_eq!((out.hits.len(), out.total), (1, 4));
        assert!(
            search(&snap, &[], &SearchQuery::new("  ", 10))
                .hits
                .is_empty()
        );
    }

    #[test]
    fn the_overlay_replaces_its_files() {
        use SymbolKind as K;
        let snap = fixture();
        let overlay = vec![(
            FileKey::new(0, "src/cart.ts"),
            file("typescript", &[("placeOrder", K::Function, &[])]),
        )];
        let out = search(&snap, &overlay, &SearchQuery::new("place", 10));
        let found = names(&out);
        assert!(found.contains(&"src/cart.ts:placeOrder".to_owned()));
        assert!(!found.contains(&"src/cart.ts:replace".to_owned()));
        assert!(out.hits.iter().any(|h| h.unsaved));
        assert_eq!(exact(&snap, &overlay, "place", 10).len(), 1);
    }

    #[test]
    fn many_symbols_search_on_threads_alike() {
        use SymbolKind as K;
        let mut snap = Vec::new();
        for f in 0..400 {
            let names: Vec<String> = (0..500).map(|i| format!("handler{f}x{i}")).collect();
            let syms: Vec<(&str, K, &[&str])> = names
                .iter()
                .map(|n| (n.as_str(), K::Function, &[][..]))
                .collect();
            snap.push((
                FileKey::new(0, format!("f{f:03}.ts")),
                file("typescript", &syms),
            ));
        }
        let out = search(&snap, &[], &SearchQuery::new("handler7x42", 5));
        assert_eq!(out.searched, 200_000);
        assert_eq!(names(&out)[0], "f007.ts:handler7x42");
        assert!(out.total >= 5);
    }
}
