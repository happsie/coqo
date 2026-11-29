// SPDX-License-Identifier: Apache-2.0

//! Saving an index to disk and loading it back, so a restart is warm.
//!
//! The file is a small binary format: a magic, the format version, a hash
//! of the bundled symbols queries (an index made by other queries is
//! stale), the roots it was made for, then each file's key, stamp,
//! language, string arena and records. Everything is little-endian and
//! length-prefixed. A file that is truncated, from another version or for
//! other roots loads as nothing: the index is rebuilt.

use std::fs;
use std::io::{self, BufWriter, Write as _};
use std::path::Path;
use std::sync::Arc;

use coqo_syntax::Language;

use crate::file::{FileSymbols, Pos, Record};
use crate::index::{FileKey, Stamp, SymbolIndex};

const MAGIC: &[u8; 8] = b"COQOSYMS";
const VERSION: u32 = 1;

/// A hash of every bundled language's symbols query, so a change to one
/// invalidates saved indexes.
pub fn queries_hash() -> u64 {
    // FNV-1a: stable across runs and platforms, unlike `DefaultHasher`.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for lang in coqo_syntax::languages() {
        for b in lang.id().bytes().chain(lang.symbols_query().bytes()) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// Write `index`, made for `roots` (`(id, canonical path)`), to `path`
/// atomically (a temporary file renamed over it).
pub fn save(index: &SymbolIndex, roots: &[(u32, String)], path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut w = BufWriter::new(fs::File::create(&tmp)?);
        w.write_all(MAGIC)?;
        put_u32(&mut w, VERSION)?;
        put_u64(&mut w, queries_hash())?;
        put_u32(&mut w, roots.len() as u32)?;
        for (id, root) in roots {
            put_u32(&mut w, *id)?;
            put_str(&mut w, root)?;
        }
        put_u64(&mut w, index.files() as u64)?;
        for (key, entry) in index.entries() {
            put_u32(&mut w, key.root)?;
            put_str(&mut w, &key.path)?;
            put_u64(&mut w, entry.stamp.mtime_ns)?;
            put_u64(&mut w, entry.stamp.size)?;
            let (arena, records) = entry.symbols.parts();
            put_str(&mut w, entry.symbols.language())?;
            put_str(&mut w, arena)?;
            put_u32(&mut w, records.len() as u32)?;
            for r in records {
                for n in [
                    r.name.0,
                    r.name.1,
                    r.container.0,
                    r.container.1,
                    r.mask,
                    r.start.line,
                    r.start.character,
                    r.end.line,
                    r.end.character,
                    r.def_lines.0,
                    r.def_lines.1,
                ] {
                    put_u32(&mut w, n)?;
                }
                w.write_all(&[r.kind])?;
            }
        }
        w.flush()?;
        w.get_ref().sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// Load the index at `path` if it was made for `roots` by these queries.
/// `None` when there is none, or it is stale or damaged.
pub fn load(path: &Path, roots: &[(u32, String)]) -> Option<SymbolIndex> {
    let bytes = fs::read(path).ok()?;
    let mut r = Reader { bytes: &bytes };
    if r.take(8)? != MAGIC || r.u32()? != VERSION || r.u64()? != queries_hash() {
        return None;
    }
    let n_roots = r.u32()? as usize;
    let mut saved = Vec::with_capacity(n_roots.min(64));
    for _ in 0..n_roots {
        saved.push((r.u32()?, r.str()?.to_owned()));
    }
    if saved != roots {
        return None;
    }
    let files = r.u64()?;
    let mut index = SymbolIndex::new();
    for _ in 0..files {
        let root = r.u32()?;
        let path: Arc<str> = r.str()?.into();
        let stamp = Stamp {
            mtime_ns: r.u64()?,
            size: r.u64()?,
        };
        let language = Language::by_id(r.str()?)?.id();
        let arena = r.str()?.to_owned();
        let n = r.u32()? as usize;
        let mut records = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            let mut v = [0u32; 11];
            for x in &mut v {
                *x = r.u32()?;
            }
            let kind = r.take(1)?[0];
            records.push(Record {
                name: (v[0], v[1]),
                container: (v[2], v[3]),
                mask: v[4],
                start: Pos::new(v[5], v[6]),
                end: Pos::new(v[7], v[8]),
                def_lines: (v[9], v[10]),
                kind,
            });
        }
        let symbols = FileSymbols::from_parts(language, arena, records)?;
        index.insert(FileKey { root, path }, stamp, Arc::new(symbols));
    }
    r.bytes.is_empty().then_some(index)
}

fn put_u32(w: &mut impl io::Write, n: u32) -> io::Result<()> {
    w.write_all(&n.to_le_bytes())
}

fn put_u64(w: &mut impl io::Write, n: u64) -> io::Result<()> {
    w.write_all(&n.to_le_bytes())
}

fn put_str(w: &mut impl io::Write, s: &str) -> io::Result<()> {
    put_u32(w, s.len() as u32)?;
    w.write_all(s.as_bytes())
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.bytes.len() < n {
            return None;
        }
        let (head, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn str(&mut self) -> Option<&'a str> {
        let n = self.u32()? as usize;
        std::str::from_utf8(self.take(n)?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_refuses_stale_or_damaged_files() {
        let java = Language::by_id("java").unwrap();
        let mut index = SymbolIndex::new();
        let text = "package a;\nclass Checkout {\n  void place() {}\n  int total;\n}\n";
        index.insert(
            FileKey::new(1, "src/Checkout.java"),
            Stamp {
                mtime_ns: 42,
                size: text.len() as u64,
            },
            Arc::new(FileSymbols::extract(java, text)),
        );
        index.insert(
            FileKey::new(1, "src/Empty.java"),
            Stamp::default(),
            Arc::new(FileSymbols::empty("java")),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("symbols.idx");
        let roots = vec![(1, "/src/app".to_owned())];
        save(&index, &roots, &path).unwrap();

        let loaded = load(&path, &roots).expect("loads");
        assert_eq!((loaded.files(), loaded.symbols()), (2, 3));
        let key = FileKey::new(1, "src/Checkout.java");
        let entry = loaded.get(&key).unwrap();
        assert_eq!(entry.stamp.mtime_ns, 42);
        assert_eq!(*entry.symbols, *index.get(&key).unwrap().symbols);

        assert!(load(&path, &[(1, "/elsewhere".to_owned())]).is_none());
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() - 3]).unwrap();
        assert!(load(&path, &roots).is_none(), "truncated");
        let mut other = bytes.clone();
        other[8] = 99;
        fs::write(&path, &other).unwrap();
        assert!(load(&path, &roots).is_none(), "another version");
        assert!(load(&dir.path().join("missing"), &roots).is_none());
    }
}
