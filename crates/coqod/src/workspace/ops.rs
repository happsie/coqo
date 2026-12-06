// SPDX-License-Identifier: Apache-2.0

//! `fs/create`, `fs/rename`, `fs/delete`: the file tree's operations.
//! Synchronous; the service calls these on a blocking thread.
//!
//! An entry is named by its parent folder and its name. The parent is
//! resolved like any other path (lexically checked, symlinks followed, and
//! the real folder required to be inside the roots), but the entry itself is
//! not followed: renaming or deleting a symlink acts on the link, never on
//! what it points at, so a link cannot carry an operation outside the
//! workspace. New entries are created with `create_new` / `mkdir`, which
//! never follow a symlink at the final name either.
//!
//! The checks and the operation are separate steps, so a local process that
//! swaps a folder for a symlink in between could redirect one. The daemon
//! only ever acts for the same user, so this is accepted for the user's
//! own operations (as for reads).
//!
//! **A mod's operations are confined** ([`Roots::confined`], #1072): the
//! gate checked each path and passes it real and symlink-free, so it is
//! opened with no symlink followed on the way ([`confined`]) and the
//! operation acts on the folders' handles: `mkdirat` and `O_EXCL` creates,
//! `renameat` between the two folders, a copy that follows nothing, and a
//! move into the trash folder. A folder swapped for a symlink since the
//! check refuses the operation. The OS trash (`fs/delete`) and restoring
//! from it take paths: the parent is re-checked against its handle right
//! before, which leaves only the moment between that and the trash's own
//! call.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use coqo_protocol::ErrorObject;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::fs::EntryKind;

use super::error;
use super::fs::Roots;
use super::paths;
use crate::confined::{self, Dir, Limit};

/// Where `fs/delete` puts what it deletes, unless asked to delete for good.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Trash {
    /// The operating system's trash (the freedesktop.org trash on Linux,
    /// the Finder's on macOS), through the `trash` crate.
    #[default]
    System,
    /// Move deleted entries into this folder instead (tests, so they never
    /// touch the user's trash).
    Folder(PathBuf),
}

/// An entry named by a client path: its parent's real folder (inside the
/// roots) and its name.
#[derive(Debug)]
pub(crate) struct Entry {
    /// The path's components, normalised.
    pub comps: Vec<String>,
    /// The entry: the parent's real folder joined with the name. Not
    /// resolved itself (it may be a symlink, or not exist yet).
    pub path: PathBuf,
    /// The parent folder's handle, when [`Roots::confined`].
    pub dir: Option<Dir>,
}

impl Entry {
    /// The client path, normalised.
    pub fn rel(&self) -> String {
        self.comps.join("/")
    }

    /// The entry's name in its folder.
    pub fn name(&self) -> &OsStr {
        OsStr::new(self.comps.last().map_or("", String::as_str))
    }
}

/// Whether the parent folder of `entry`, as its path resolves now, is still
/// the one its handle holds: the re-check right before an act that takes a
/// path (the OS trash). Not confined: nothing to re-check.
pub(crate) fn still_there(entry: &Entry) -> Result<(), ErrorObject> {
    let (Some(dir), Some(parent)) = (&entry.dir, entry.path.parent()) else {
        return Ok(());
    };
    if dir.is_at(parent) {
        return Ok(());
    }
    Err(error::io(
        entry.rel(),
        &io::Error::other(
            "it changed since it was checked: a folder on the way to it is a symlink now, or was moved",
        ),
    ))
}

/// Resolve the parent of `rel` and name the entry in it. `rel` must not be
/// the root itself.
pub(crate) fn entry(roots: &Roots<'_>, rel: &str) -> Result<Entry, ErrorObject> {
    let comps = paths::parse_rel(rel)?;
    let Some((name, parents)) = comps.split_last() else {
        return Err(ErrorObject::invalid_params(
            "a workspace root cannot be created, renamed or deleted here",
        ));
    };
    let parent_rel = parents.join("/");
    if roots.confined {
        let real = paths::join(roots.root, parents);
        let dir = confined::open_dir(&real).map_err(|e| error::io(&parent_rel, &e))?;
        return Ok(Entry {
            path: real.join(name),
            comps: comps.into_iter().map(str::to_owned).collect(),
            dir: Some(dir),
        });
    }
    let (_, parent) = paths::resolve(roots.root, roots.all, &parent_rel)?;
    if !parent.meta.is_dir() {
        return Err(error::not_a_directory(&parent_rel));
    }
    Ok(Entry {
        path: parent.real.join(name),
        comps: comps.into_iter().map(str::to_owned).collect(),
        dir: None,
    })
}

/// Refuse to move or delete a workspace root, or a folder holding one.
fn not_a_root(roots: &Roots<'_>, entry: &Entry) -> Result<(), ErrorObject> {
    if roots.all.iter().any(|r| r.starts_with(&entry.path)) {
        return Err(ErrorObject::invalid_params(format!(
            "{:?} is (or holds) a root of the workspace; remove the root instead",
            entry.rel()
        )));
    }
    Ok(())
}

/// The entry's own metadata (not its target's), or `NOT_FOUND`.
fn existing(entry: &Entry) -> Result<fs::Metadata, ErrorObject> {
    fs::symlink_metadata(&entry.path).map_err(|e| error::io(entry.rel(), &e))
}

/// `fs/create`. Returns the normalised path.
pub(crate) fn create(roots: &Roots<'_>, rel: &str, kind: EntryKind) -> Result<String, ErrorObject> {
    if kind == EntryKind::Other {
        return Err(ErrorObject::invalid_params(
            "fs/create makes a `file` or a `dir`",
        ));
    }
    let comps = paths::parse_rel(rel)?;
    if comps.is_empty() {
        return Err(ErrorObject::invalid_params(
            "fs/create needs the path of the new entry",
        ));
    }
    if roots.confined {
        return create_confined(roots, &comps, kind);
    }
    // The deepest folder on the way that exists already; the rest is made.
    let mut have = comps.len() - 1;
    while have > 0 && fs::symlink_metadata(paths::join(roots.root, &comps[..have])).is_err() {
        have -= 1;
    }
    let base_rel = comps[..have].join("/");
    let (_, base) = paths::resolve(roots.root, roots.all, &base_rel)?;
    if !base.meta.is_dir() {
        return Err(error::not_a_directory(&base_rel));
    }
    let mut dir = base.real;
    for (i, name) in comps.iter().enumerate().skip(have) {
        let path = dir.join(name);
        let shown = comps[..=i].join("/");
        let last = i + 1 == comps.len();
        let made = if last && kind == EntryKind::File {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map(drop)
        } else {
            fs::create_dir(&path)
        };
        match made {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(error::exists(&shown));
            }
            Err(e) => return Err(error::io(&shown, &e)),
        }
        dir = path;
    }
    Ok(comps.join("/"))
}

/// [`create`] through handles: each folder on the way opened with no
/// symlink followed, the missing ones made with `mkdirat`, the entry made
/// beneath its folder's handle.
fn create_confined(
    roots: &Roots<'_>,
    comps: &[&str],
    kind: EntryKind,
) -> Result<String, ErrorObject> {
    let mut dir = confined::open_dir(roots.root).map_err(|e| error::io(".", &e))?;
    for (i, name) in comps.iter().enumerate() {
        let shown = comps[..=i].join("/");
        let name = OsStr::new(name);
        let last = i + 1 == comps.len();
        let made = if last && kind == EntryKind::File {
            dir.create_file(name).map(drop)
        } else if last {
            dir.create_dir(name)
        } else {
            match dir.dir(name) {
                Ok(next) => {
                    dir = next;
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => dir.create_dir(name),
                Err(e) => Err(e),
            }
        };
        match made {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return Err(error::exists(&shown));
            }
            Err(e) => return Err(error::io(&shown, &e)),
        }
        if !last {
            dir = dir.dir(name).map_err(|e| error::io(&shown, &e))?;
        }
    }
    Ok(comps.join("/"))
}

/// What [`rename`] moved, as real paths.
#[derive(Debug)]
pub(crate) struct Renamed {
    pub from: PathBuf,
    pub to: PathBuf,
    /// The new client path, normalised.
    pub rel: String,
}

/// Whether two entries are the same file (a case-only rename on a
/// case-insensitive file system).
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    a.dev() == b.dev() && a.ino() == b.ino()
}

/// `fs/rename`.
pub(crate) fn rename(roots: &Roots<'_>, from: &str, to: &str) -> Result<Renamed, ErrorObject> {
    let source = entry(roots, from)?;
    let meta = existing(&source)?;
    not_a_root(roots, &source)?;
    let target = entry(roots, to)?;
    let renamed = Renamed {
        from: source.path.clone(),
        to: target.path.clone(),
        rel: target.rel(),
    };
    if source.path == target.path {
        return Ok(renamed);
    }
    if meta.is_dir() && target.path.starts_with(&source.path) {
        return Err(ErrorObject::invalid_params(format!(
            "cannot move {:?} into itself",
            source.rel()
        )));
    }
    if let Ok(there) = fs::symlink_metadata(&target.path)
        && !same_file(&meta, &there)
    {
        return Err(error::exists(&target.rel()));
    }
    match (&source.dir, &target.dir) {
        (Some(from), Some(to)) => from.rename(source.name(), to, target.name()),
        _ => fs::rename(&source.path, &target.path),
    }
    .map_err(|e| error::io(source.rel(), &e))?;
    Ok(renamed)
}

/// The first name for a copy of `name` that `taken` doesn't refuse: `name`
/// itself, then `stem copy.ext`, `stem copy 2.ext`, … (the extension is what
/// follows the last dot, unless the name starts with it: `.env copy`).
fn copy_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_owned();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    (1u32..)
        .map(|n| match n {
            1 => format!("{stem} copy{ext}"),
            n => format!("{stem} copy {n}{ext}"),
        })
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| name.to_owned())
}

/// Copy `from` to `to` (which does not exist): a folder with everything in
/// it. A symlink is copied as a link, never through to its target, so a
/// link cannot carry a copy's reads outside the workspace.
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)
    } else if meta.is_dir() {
        fs::create_dir(to)?;
        for child in fs::read_dir(from)? {
            let child = child?;
            copy_tree(&child.path(), &to.join(child.file_name()))?;
        }
        fs::set_permissions(to, meta.permissions())
    } else if meta.is_file() {
        fs::copy(from, to).map(drop)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a file, a folder or a link",
        ))
    }
}

/// `fs/copy`. Returns the copy's normalised path.
pub(crate) fn copy(roots: &Roots<'_>, from: &str, dir: &str) -> Result<String, ErrorObject> {
    let source = entry(roots, from)?;
    let meta = existing(&source)?;
    let (dir_comps, target_real, target_dir) = if roots.confined {
        let comps: Vec<String> = paths::parse_rel(dir)?
            .into_iter()
            .map(str::to_owned)
            .collect();
        let real = roots.root.join(comps.join("/"));
        let handle = confined::open_dir(&real).map_err(|e| error::io(dir, &e))?;
        (comps, real, Some(handle))
    } else {
        let (comps, resolved) = paths::resolve(roots.root, roots.all, dir)?;
        if !resolved.meta.is_dir() {
            return Err(error::not_a_directory(dir));
        }
        (comps, resolved.real, None)
    };
    if meta.is_dir() && target_real.starts_with(&source.path) {
        return Err(ErrorObject::invalid_params(format!(
            "cannot copy {:?} into itself",
            source.rel()
        )));
    }
    let name = source.comps.last().map_or("entry", String::as_str);
    let name = copy_name(name, |candidate| {
        fs::symlink_metadata(target_real.join(candidate)).is_ok()
    });
    let to = target_real.join(&name);
    let copied = match (&source.dir, &target_dir) {
        (Some(from), Some(into)) => confined::copy(
            from,
            source.name(),
            into,
            OsStr::new(&name),
            &mut Limit::none(),
        )
        .map(drop),
        _ => copy_tree(&source.path, &to),
    };
    if let Err(e) = copied {
        // Don't leave half a copy behind (but never what was there).
        match &target_dir {
            Some(_) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Some(into) => {
                let _ = into.remove_all(OsStr::new(&name));
            }
            None => {
                let _ = match fs::symlink_metadata(&to) {
                    Ok(m) if m.is_dir() => fs::remove_dir_all(&to),
                    Ok(_) => fs::remove_file(&to),
                    Err(_) => Ok(()),
                };
            }
        }
        return Err(match e.kind() {
            io::ErrorKind::AlreadyExists => error::exists(&name),
            io::ErrorKind::InvalidInput => ErrorObject::invalid_params(format!(
                "{:?} is not a file, a folder or a link, so it cannot be copied",
                source.rel()
            )),
            _ => error::io(source.rel(), &e),
        });
    }
    let mut comps = dir_comps;
    comps.push(name);
    Ok(comps.join("/"))
}

/// What [`delete`] did.
#[derive(Debug)]
pub(crate) struct Deleted {
    /// Where [`Trash::Folder`] put it.
    pub binned: Option<PathBuf>,
}

/// `fs/delete`.
pub(crate) fn delete(
    roots: &Roots<'_>,
    rel: &str,
    permanent: bool,
    trash: &Trash,
) -> Result<Deleted, ErrorObject> {
    let entry = entry(roots, rel)?;
    let meta = existing(&entry)?;
    not_a_root(roots, &entry)?;
    if permanent {
        let removed = if let Some(dir) = &entry.dir {
            dir.remove_all(entry.name())
        } else if meta.is_dir() {
            fs::remove_dir_all(&entry.path)
        } else {
            fs::remove_file(&entry.path)
        };
        removed.map_err(|e| error::io(entry.rel(), &e))?;
        return Ok(Deleted { binned: None });
    }
    let binned = match trash {
        Trash::System => {
            still_there(&entry)?;
            trash::delete(&entry.path).map_err(|e| trash_failed(&entry, &e))?;
            None
        }
        Trash::Folder(folder) => Some(to_folder(&entry, folder)?),
    };
    Ok(Deleted { binned })
}

fn trash_failed(entry: &Entry, e: &dyn std::fmt::Display) -> ErrorObject {
    ErrorObject::new(
        codes::TRASH_FAILED,
        format!(
            "cannot move {:?} to the trash ({e}); it was left alone. Delete it permanently instead",
            entry.rel()
        ),
    )
}

/// [`Trash::Folder`]: move the entry in under a name not taken yet, and
/// say where.
fn to_folder(entry: &Entry, folder: &Path) -> Result<PathBuf, ErrorObject> {
    fs::create_dir_all(folder).map_err(|e| trash_failed(entry, &e))?;
    let name = entry.comps.last().map_or("entry", String::as_str);
    let mut n = 0u32;
    loop {
        let to = if n == 0 {
            folder.join(name)
        } else {
            folder.join(format!("{name}.{n}"))
        };
        if fs::symlink_metadata(&to).is_err() {
            let moved = match &entry.dir {
                Some(dir) => confined::open_own_dir(folder).and_then(|bin| {
                    dir.rename(entry.name(), &bin, to.file_name().unwrap_or_default())
                }),
                None => fs::rename(&entry.path, &to),
            };
            return moved.map(|()| to).map_err(|e| trash_failed(entry, &e));
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests;
