// SPDX-License-Identifier: Apache-2.0

//! Unpacking a verified download into an empty staging folder, safely
//! (ADR 0045).
//!
//! Only folders, regular files and symbolic links are allowed. Every path
//! must be relative and stay inside the folder (no `..`, no root). A link
//! must be relative and point inside the folder too, and links are made
//! last, so nothing is ever written through one. Once they are all made,
//! each is resolved again on disk, so a target that climbs out through
//! another link is refused too. Files get mode 0755 or
//! 0644 (no set-id bits, nothing writable by others), whatever the archive
//! says; nothing is written twice; entry counts and unpacked bytes are
//! capped.
//!
//! The zip reader is a small one of our own (stored and deflated entries,
//! through flate2): enough for the upstream archives Coqo pins, and no new
//! dependency in the daemon.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Component, Path, PathBuf};

use coqo_lsp_client::registry::ArchiveFormat;

/// Entries allowed in one archive.
const MAX_ENTRIES: usize = 200_000;
/// Bytes one archive may unpack to.
const MAX_UNPACKED: u64 = 6 * 1024 * 1024 * 1024;

/// Why an archive was refused.
#[derive(Debug, thiserror::Error)]
pub enum UnpackError {
    /// It tries to leave the folder, or holds something that is not a file,
    /// a folder or a link inside it.
    #[error("the download is not safe to unpack: {0}")]
    Unsafe(String),
    /// It could not be read or written.
    #[error("unpacking failed: {0}")]
    Io(String),
}

fn io_err(what: impl std::fmt::Display) -> impl FnOnce(io::Error) -> UnpackError {
    move |e| UnpackError::Io(format!("{what}: {e}"))
}

/// The relative, plain path of an entry: no `..`, no root; `.` components
/// are dropped.
fn plain_path(path: &Path) -> Result<PathBuf, UnpackError> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(c) => out.push(c),
            Component::CurDir => {}
            _ => {
                return Err(UnpackError::Unsafe(format!(
                    "{} leaves the install folder",
                    path.display()
                )));
            }
        }
    }
    Ok(out)
}

/// Whether link `link` (relative to the folder) pointing at `target` stays
/// inside the folder: `target` is relative and, resolved from the link's
/// folder without following anything, never climbs out.
fn link_stays_inside(link: &Path, target: &Path) -> bool {
    if target.is_absolute() || target.as_os_str().is_empty() {
        return false;
    }
    let mut depth: i64 = link.parent().map_or(0, |p| p.components().count() as i64);
    for c in target.components() {
        match c {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// What unpacking writes, in order; links come last.
struct Writer<'a> {
    into: &'a Path,
    entries: usize,
    unpacked: u64,
    links: Vec<(PathBuf, PathBuf)>,
}

impl<'a> Writer<'a> {
    fn new(into: &'a Path) -> Self {
        Self {
            into,
            entries: 0,
            unpacked: 0,
            links: Vec::new(),
        }
    }

    fn count(&mut self) -> Result<(), UnpackError> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(UnpackError::Unsafe(format!(
                "more than {MAX_ENTRIES} entries"
            )));
        }
        Ok(())
    }

    fn dir(&mut self, path: &Path) -> Result<(), UnpackError> {
        self.count()?;
        let path = plain_path(path)?;
        if path.as_os_str().is_empty() {
            return Ok(());
        }
        let dest = self.into.join(&path);
        fs::create_dir_all(&dest).map_err(io_err(format!("cannot create {}", path.display())))
    }

    fn file(
        &mut self,
        path: &Path,
        executable: bool,
        body: &mut dyn Read,
    ) -> Result<(), UnpackError> {
        self.count()?;
        let path = plain_path(path)?;
        if path.as_os_str().is_empty() {
            return Err(UnpackError::Unsafe("a file without a name".into()));
        }
        let dest = self.into.join(&path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(io_err(format!("cannot create {}", parent.display())))?;
        }
        let mode = if executable { 0o755 } else { 0o644 };
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&dest)
            .map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    UnpackError::Unsafe(format!("{} is in it twice", path.display()))
                } else {
                    UnpackError::Io(format!("cannot write {}: {e}", path.display()))
                }
            })?;
        let mut buf = vec![0; 64 * 1024];
        loop {
            let n = body
                .read(&mut buf)
                .map_err(io_err(format!("cannot read {}", path.display())))?;
            if n == 0 {
                break;
            }
            self.unpacked += n as u64;
            if self.unpacked > MAX_UNPACKED {
                return Err(UnpackError::Unsafe(format!(
                    "it unpacks to more than {MAX_UNPACKED} bytes"
                )));
            }
            out.write_all(&buf[..n])
                .map_err(io_err(format!("cannot write {}", path.display())))?;
        }
        Ok(())
    }

    fn link(&mut self, path: &Path, target: &Path) -> Result<(), UnpackError> {
        self.count()?;
        let path = plain_path(path)?;
        if path.as_os_str().is_empty() || !link_stays_inside(&path, target) {
            return Err(UnpackError::Unsafe(format!(
                "the link {} -> {} points outside the install folder",
                path.display(),
                target.display()
            )));
        }
        self.links.push((path, target.to_path_buf()));
        Ok(())
    }

    fn finish(self) -> Result<(), UnpackError> {
        for (path, target) in &self.links {
            // The lexical check above holds only if no folder on the way is
            // itself a link (a link `x -> .` would make `x/l -> ..` climb
            // out).
            let mut on_the_way = self.into.to_path_buf();
            for c in path.parent().into_iter().flat_map(Path::components) {
                on_the_way.push(c);
                if fs::symlink_metadata(&on_the_way).is_ok_and(|m| m.file_type().is_symlink()) {
                    return Err(UnpackError::Unsafe(format!(
                        "the link {} is inside another link",
                        path.display()
                    )));
                }
            }
            let dest = self.into.join(path);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(io_err(format!("cannot create {}", parent.display())))?;
            }
            std::os::unix::fs::symlink(target, &dest).map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    UnpackError::Unsafe(format!("{} is in it twice", path.display()))
                } else {
                    UnpackError::Io(format!("cannot link {}: {e}", path.display()))
                }
            })?;
        }
        // Each target was checked as written, but a target can climb
        // through another link (`x -> .`, then `y -> x/..`). Now that every
        // link is there, check where each one really goes.
        let root = fs::canonicalize(self.into).map_err(io_err("cannot read the install folder"))?;
        for (path, target) in &self.links {
            let outside = || {
                UnpackError::Unsafe(format!(
                    "the link {} -> {} points outside the install folder",
                    path.display(),
                    target.display()
                ))
            };
            match fs::canonicalize(self.into.join(path)) {
                Ok(real) if real.starts_with(&root) => {}
                Ok(_) => return Err(outside()),
                // It points at nothing (yet): it must not climb through a
                // link at all, so the lexical check holds.
                Err(_) if passes_through_a_link(self.into, path, target) => {
                    return Err(outside());
                }
                Err(_) => {}
            }
        }
        Ok(())
    }
}

/// Whether following `target` from link `link`'s folder (under `into`)
/// passes through another link before its last component.
fn passes_through_a_link(into: &Path, link: &Path, target: &Path) -> bool {
    let mut at = into.join(link.parent().unwrap_or(Path::new("")));
    let mut comps = target.components().peekable();
    while let Some(c) = comps.next() {
        match c {
            Component::Normal(name) => {
                at.push(name);
                if comps.peek().is_some()
                    && fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink())
                {
                    return true;
                }
            }
            Component::ParentDir => {
                at.pop();
            }
            _ => {}
        }
    }
    false
}

/// Unpack `archive` (in `format`) into the empty folder `into`. A `Gz` or
/// `Plain` download becomes the file `entry` (relative to `into`).
pub fn unpack(
    archive: &Path,
    format: ArchiveFormat,
    into: &Path,
    entry: &Path,
) -> Result<(), UnpackError> {
    let file = File::open(archive).map_err(io_err("cannot open the download"))?;
    let mut w = Writer::new(into);
    match format {
        ArchiveFormat::Plain => {
            w.file(entry, true, &mut BufReader::new(file))?;
        }
        ArchiveFormat::Gz => {
            let mut gz = flate2::read::GzDecoder::new(BufReader::new(file));
            w.file(entry, true, &mut gz)?;
        }
        ArchiveFormat::TarGz => {
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(BufReader::new(file)));
            let bad = |e: io::Error| UnpackError::Unsafe(format!("cannot read it: {e}"));
            for entry in tar.entries().map_err(bad)? {
                let mut entry = entry.map_err(bad)?;
                let path = entry.path().map_err(bad)?.into_owned();
                let kind = entry.header().entry_type();
                if kind.is_dir() {
                    w.dir(&path)?;
                } else if kind.is_file() {
                    let mode = entry.header().mode().map_err(bad)?;
                    w.file(&path, mode & 0o111 != 0, &mut entry)?;
                } else if kind.is_symlink() {
                    let target = entry
                        .link_name()
                        .map_err(bad)?
                        .ok_or_else(|| UnpackError::Unsafe("a link without a target".into()))?
                        .into_owned();
                    w.link(&path, &target)?;
                } else if kind.is_pax_global_extensions()
                    || kind.is_pax_local_extensions()
                    || kind.is_gnu_longname()
                    || kind.is_gnu_longlink()
                {
                    // Metadata the tar reader already applied.
                } else {
                    return Err(UnpackError::Unsafe(format!(
                        "{} is a {kind:?}, not a file, a folder or a link",
                        path.display()
                    )));
                }
            }
        }
        ArchiveFormat::Zip => zip::unpack(file, &mut w)?,
    }
    w.finish()
}

/// A minimal zip reader: the central directory, then each entry's data,
/// stored or deflated. Zip64, encryption and other methods are refused.
mod zip {
    use super::*;

    const EOCD: u32 = 0x0605_4b50;
    const CENTRAL: u32 = 0x0201_4b50;
    const LOCAL: u32 = 0x0403_4b50;
    const S_IFMT: u32 = 0o170_000;
    const S_IFLNK: u32 = 0o120_000;
    const S_IFDIR: u32 = 0o040_000;

    fn u16le(b: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([b[at], b[at + 1]])
    }

    fn u32le(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    fn bad(why: impl Into<String>) -> UnpackError {
        UnpackError::Unsafe(format!("not a zip Coqo can read: {}", why.into()))
    }

    struct Entry {
        name: String,
        method: u16,
        flags: u16,
        compressed: u64,
        size: u64,
        mode: u32,
        local: u64,
    }

    pub(super) fn unpack(mut file: File, w: &mut Writer<'_>) -> Result<(), UnpackError> {
        let len = file
            .metadata()
            .map_err(io_err("cannot read the download"))?
            .len();
        // The end record is in the last 64 KiB plus its own 22 bytes.
        let tail_len = len.min(65_557);
        file.seek(SeekFrom::Start(len - tail_len))
            .map_err(io_err("cannot read the download"))?;
        let mut tail = vec![0; tail_len as usize];
        file.read_exact(&mut tail)
            .map_err(io_err("cannot read the download"))?;
        let at = (0..tail.len().saturating_sub(21))
            .rev()
            .find(|&i| u32le(&tail, i) == EOCD)
            .ok_or_else(|| bad("no end record"))?;
        let count = u16le(&tail, at + 10) as usize;
        let cd_size = u64::from(u32le(&tail, at + 12));
        let cd_offset = u64::from(u32le(&tail, at + 16));
        if count == 0xffff || cd_offset == 0xffff_ffff || cd_size == 0xffff_ffff {
            return Err(bad("zip64"));
        }
        if cd_offset + cd_size > len {
            return Err(bad("the directory is past the end"));
        }
        file.seek(SeekFrom::Start(cd_offset))
            .map_err(io_err("cannot read the download"))?;
        let mut cd = vec![0; cd_size as usize];
        file.read_exact(&mut cd)
            .map_err(io_err("cannot read the download"))?;
        let mut entries = Vec::with_capacity(count.min(MAX_ENTRIES));
        let mut p = 0usize;
        for _ in 0..count {
            if p + 46 > cd.len() || u32le(&cd, p) != CENTRAL {
                return Err(bad("a broken directory entry"));
            }
            let (nl, el, cl) = (
                u16le(&cd, p + 28) as usize,
                u16le(&cd, p + 30) as usize,
                u16le(&cd, p + 32) as usize,
            );
            if p + 46 + nl > cd.len() {
                return Err(bad("a broken directory entry"));
            }
            let name = std::str::from_utf8(&cd[p + 46..p + 46 + nl])
                .map_err(|_| bad("a name that is not UTF-8"))?
                .to_owned();
            entries.push(Entry {
                name,
                flags: u16le(&cd, p + 8),
                method: u16le(&cd, p + 10),
                compressed: u64::from(u32le(&cd, p + 20)),
                size: u64::from(u32le(&cd, p + 24)),
                mode: u32le(&cd, p + 38) >> 16,
                local: u64::from(u32le(&cd, p + 42)),
            });
            p += 46 + nl + el + cl;
        }
        for e in entries {
            if e.flags & 1 != 0 {
                return Err(bad(format!("{} is encrypted", e.name)));
            }
            if e.compressed == 0xffff_ffff || e.size == 0xffff_ffff || e.local == 0xffff_ffff {
                return Err(bad("zip64"));
            }
            let kind = e.mode & S_IFMT;
            let is_dir = e.name.ends_with('/') || kind == S_IFDIR;
            if is_dir {
                w.dir(Path::new(&e.name))?;
                continue;
            }
            // The local header: its name and extra lengths may differ.
            file.seek(SeekFrom::Start(e.local))
                .map_err(io_err("cannot read the download"))?;
            let mut local = [0u8; 30];
            file.read_exact(&mut local)
                .map_err(io_err("cannot read the download"))?;
            if u32le(&local, 0) != LOCAL {
                return Err(bad(format!("{} has no local header", e.name)));
            }
            let skip = u64::from(u16le(&local, 26)) + u64::from(u16le(&local, 28));
            let data = e.local + 30 + skip;
            if data + e.compressed > len {
                return Err(bad(format!("{} is past the end", e.name)));
            }
            file.seek(SeekFrom::Start(data))
                .map_err(io_err("cannot read the download"))?;
            let raw = (&mut file).take(e.compressed);
            let mut body: Box<dyn Read + '_> = match e.method {
                0 => Box::new(raw),
                8 => Box::new(flate2::read::DeflateDecoder::new(raw).take(e.size)),
                m => return Err(bad(format!("{} uses method {m}", e.name))),
            };
            if kind == S_IFLNK {
                let mut target = Vec::new();
                (&mut body)
                    .take(4096)
                    .read_to_end(&mut target)
                    .map_err(io_err(format!("cannot read {}", e.name)))?;
                let target = String::from_utf8(target)
                    .map_err(|_| bad(format!("the link {} is not UTF-8", e.name)))?;
                w.link(Path::new(&e.name), Path::new(&target))?;
            } else if kind == 0 || kind == 0o100_000 {
                w.file(Path::new(&e.name), e.mode & 0o111 != 0, &mut body)?;
            } else {
                return Err(UnpackError::Unsafe(format!(
                    "{} is not a file, a folder or a link",
                    e.name
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_must_stay_inside() {
        let ok = |l: &str, t: &str| link_stays_inside(Path::new(l), Path::new(t));
        assert!(ok("jbr/legal/java.se/LICENSE", "../java.base/LICENSE"));
        assert!(ok("a/b", "c"));
        assert!(!ok("a/b", "../../etc/passwd"));
        assert!(!ok("b", "/etc/passwd"));
        assert!(!ok("b", ".."));
        assert!(!ok("b", ""));
    }

    /// Links made by a writer into a fresh folder, then checked.
    fn links(links: &[(&str, &str)]) -> Result<(), UnpackError> {
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().join("staging");
        fs::create_dir(&into).unwrap();
        let mut w = Writer::new(&into);
        w.dir(Path::new("real")).unwrap();
        w.file(Path::new("real/f"), false, &mut io::empty())
            .unwrap();
        for (link, target) in links {
            w.link(Path::new(link), Path::new(target))?;
        }
        w.finish()
    }

    #[test]
    fn a_link_cannot_climb_out_through_another_link() {
        // Each target alone stays inside; together they climb out.
        let e = links(&[("x", "."), ("y", "x/..")]).unwrap_err();
        assert!(matches!(e, UnpackError::Unsafe(_)), "{e}");
        // The same, in the other order, and pointing at nothing.
        let e = links(&[("y", "x/../gone"), ("x", ".")]).unwrap_err();
        assert!(matches!(e, UnpackError::Unsafe(_)), "{e}");
    }

    #[test]
    fn links_through_links_that_stay_inside_are_kept() {
        // A framework's layout: `Current -> real`, `f -> Current/f`.
        links(&[("Current", "real"), ("f", "Current/f")]).unwrap();
        // Pointing at nothing, without climbing through a link.
        links(&[("dangling", "real/gone")]).unwrap();
    }
}
