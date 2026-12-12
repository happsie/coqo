// SPDX-License-Identifier: Apache-2.0

//! The index of one workspace: every indexed file's definitions, with the
//! stamp (modification time and size) they were read at.
//!
//! Searches run on a [`Snapshot`]: the files with symbols as an immutable
//! list, rebuilt on the first search after a change (cloning one `Arc` per
//! file), so a search never holds the index's lock.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::file::FileSymbols;

/// A file of the workspace: its root's id and its `/`-separated path
/// relative to the root.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileKey {
    /// The root (a workspace root id).
    pub root: u32,
    /// The root-relative path.
    pub path: Arc<str>,
}

impl FileKey {
    /// `path` under `root`.
    pub fn new(root: u32, path: impl Into<Arc<str>>) -> Self {
        Self {
            root,
            path: path.into(),
        }
    }

    /// Whether it is `dir` or inside it (`dir` empty: the whole root).
    pub fn is_at_or_under(&self, root: u32, dir: &str) -> bool {
        self.root == root
            && (dir.is_empty()
                || self
                    .path
                    .strip_prefix(dir)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
    }
}

/// When a file was read: its modification time and size. A file whose
/// stamp is unchanged is not read again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Stamp {
    /// Modification time, in nanoseconds since the Unix epoch.
    pub mtime_ns: u64,
    /// Size in bytes.
    pub size: u64,
}

impl Stamp {
    /// The stamp of a file's metadata.
    pub fn of(meta: &std::fs::Metadata) -> Self {
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
        Self {
            mtime_ns,
            size: meta.len(),
        }
    }

    /// The stamp of the file at `path`, if it is one.
    pub fn read(path: &std::path::Path) -> Option<Self> {
        std::fs::metadata(path)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .map(|m| Self::of(&m))
    }

    /// A stamp for "now", for text that is not on disk.
    pub fn now(size: u64) -> Self {
        let mtime_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
        Self { mtime_ns, size }
    }
}

/// One file's entry.
#[derive(Clone, Debug)]
pub struct Entry {
    /// When it was read.
    pub stamp: Stamp,
    /// What was found in it.
    pub symbols: Arc<FileSymbols>,
}

/// The files with symbols, as a search sees them.
pub type Snapshot = Arc<[(FileKey, Arc<FileSymbols>)]>;

/// The symbol index of one workspace. See the module docs.
#[derive(Debug, Default)]
pub struct SymbolIndex {
    files: HashMap<FileKey, Entry>,
    symbols: usize,
    snapshot: Option<Snapshot>,
    listing: Option<Listing>,
}

/// Every file of the index and its language id, as a references search
/// reads them.
pub type Listing = Arc<[(FileKey, &'static str)]>;

impl SymbolIndex {
    /// An empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// How many files it holds (with or without symbols).
    pub fn files(&self) -> usize {
        self.files.len()
    }

    /// How many symbols it holds.
    pub fn symbols(&self) -> usize {
        self.symbols
    }

    /// The entry of `key`.
    pub fn get(&self, key: &FileKey) -> Option<&Entry> {
        self.files.get(key)
    }

    /// The stamp `key` was read at.
    pub fn stamp(&self, key: &FileKey) -> Option<Stamp> {
        self.files.get(key).map(|e| e.stamp)
    }

    /// Every file it holds.
    pub fn keys(&self) -> impl Iterator<Item = &FileKey> {
        self.files.keys()
    }

    /// Every file and its entry.
    pub fn entries(&self) -> impl Iterator<Item = (&FileKey, &Entry)> {
        self.files.iter()
    }

    /// Put `key`'s symbols, read at `stamp`.
    pub fn insert(&mut self, key: FileKey, stamp: Stamp, symbols: Arc<FileSymbols>) {
        self.symbols += symbols.len();
        if !self.files.contains_key(&key) {
            self.listing = None;
        }
        let changed = !symbols.is_blank();
        if let Some(old) = self.files.insert(key, Entry { stamp, symbols }) {
            self.symbols -= old.symbols.len();
            if !old.symbols.is_blank() || changed {
                self.snapshot = None;
            }
        } else if changed {
            self.snapshot = None;
        }
    }

    /// Drop `key`. Returns whether it was there.
    pub fn remove(&mut self, key: &FileKey) -> bool {
        match self.files.remove(key) {
            Some(old) => {
                self.symbols -= old.symbols.len();
                self.listing = None;
                if !old.symbols.is_blank() {
                    self.snapshot = None;
                }
                true
            }
            None => false,
        }
    }

    /// Drop every file `keep` says no to. Returns how many went.
    pub fn retain(&mut self, mut keep: impl FnMut(&FileKey) -> bool) -> usize {
        let before = self.files.len();
        let mut dropped_symbols = 0;
        let mut dropped_seen = false;
        self.files.retain(|k, e| {
            let kept = keep(k);
            if !kept {
                dropped_symbols += e.symbols.len();
                dropped_seen |= !e.symbols.is_blank();
            }
            kept
        });
        let gone = before - self.files.len();
        if gone > 0 {
            self.symbols -= dropped_symbols;
            self.listing = None;
            if dropped_seen {
                self.snapshot = None;
            }
        }
        gone
    }

    /// Every file and its language, as they are now.
    pub fn listing(&mut self) -> Listing {
        let files = &self.files;
        Arc::clone(self.listing.get_or_insert_with(|| {
            let mut list: Vec<(FileKey, &'static str)> = files
                .iter()
                .map(|(k, e)| (k.clone(), e.symbols.language()))
                .collect();
            list.sort_by(|a, b| a.0.cmp(&b.0));
            list.into()
        }))
    }

    /// The files with symbols or imports (a barrel file that only
    /// re-exports), as they are now.
    pub fn snapshot(&mut self) -> Snapshot {
        let files = &self.files;
        Arc::clone(self.snapshot.get_or_insert_with(|| {
            let mut list: Vec<(FileKey, Arc<FileSymbols>)> = files
                .iter()
                .filter(|(_, e)| !e.symbols.is_blank())
                .map(|(k, e)| (k.clone(), Arc::clone(&e.symbols)))
                .collect();
            // A stable order, so equal results come back the same way.
            list.sort_by(|a, b| a.0.cmp(&b.0));
            list.into()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::{FileSymbolsBuilder, Pos};
    use coqo_syntax::SymbolKind;

    fn file(names: &[&str]) -> Arc<FileSymbols> {
        let mut b = FileSymbolsBuilder::new("rust");
        for n in names {
            b.push(
                n,
                SymbolKind::Function,
                [],
                Pos::default(),
                Pos::default(),
                (0, 0),
            );
        }
        Arc::new(b.finish())
    }

    #[test]
    fn counts_and_snapshots_follow_changes() {
        let mut index = SymbolIndex::new();
        index.insert(FileKey::new(1, "a.rs"), Stamp::default(), file(&["a", "b"]));
        index.insert(FileKey::new(1, "src/b.rs"), Stamp::default(), file(&["c"]));
        index.insert(FileKey::new(1, "src/empty.rs"), Stamp::default(), file(&[]));
        assert_eq!((index.files(), index.symbols()), (3, 3));
        let first = index.snapshot();
        assert_eq!(first.len(), 2, "files without symbols are left out");
        assert!(Arc::ptr_eq(&first, &index.snapshot()), "unchanged: reused");

        index.insert(FileKey::new(1, "a.rs"), Stamp::default(), file(&["a"]));
        assert_eq!(index.symbols(), 2);
        assert!(!Arc::ptr_eq(&first, &index.snapshot()));

        assert_eq!(index.retain(|k| !k.is_at_or_under(1, "src")), 2);
        assert_eq!((index.files(), index.symbols()), (1, 1));
        assert!(index.remove(&FileKey::new(1, "a.rs")));
        assert_eq!(index.snapshot().len(), 0);
    }

    #[test]
    fn under_a_folder() {
        let k = FileKey::new(1, "src/lib/a.rs");
        assert!(k.is_at_or_under(1, "src"));
        assert!(k.is_at_or_under(1, "src/lib/a.rs"));
        assert!(k.is_at_or_under(1, ""));
        assert!(!k.is_at_or_under(1, "sr"));
        assert!(!k.is_at_or_under(2, "src"));
    }
}
