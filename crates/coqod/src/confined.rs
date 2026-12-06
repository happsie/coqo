// SPDX-License-Identifier: Apache-2.0

//! Acting on a checked path through handles, never resolving it again
//! (#1031, ADR 0055 "Trust and permissions").
//!
//! A path check resolves symlinks and approves a real, symlink-free
//! location. Acting on that path later would resolve it again, so a process
//! that swaps a folder on the way for a symlink in between could redirect
//! the act (into `.git/hooks`, or out of the root). Here a real path is
//! opened with **no symlink followed anywhere on it**:
//! `openat2(RESOLVE_NO_SYMLINKS)` on Linux, and elsewhere (or on a Linux
//! without `openat2`) a walk from `/` that opens each folder with
//! `O_NOFOLLOW`. A symlink on the way fails the open, and everything after
//! acts on the folder's handle: files are read, made, written and renamed
//! relative to it, so they land where the check approved, or nowhere.
//!
//! Unix only, as the daemon is.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Permissions};
use std::io::{self, Write as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use nix::errno::Errno;
use nix::fcntl::{AT_FDCWD, AtFlags, OFlag, openat, readlinkat, renameat};
use nix::sys::stat::{FileStat, Mode, SFlag, fstat, fstatat, mkdirat};
use nix::unistd::{UnlinkatFlags, symlinkat, unlinkat};

/// A folder opened with no symlink followed on the way to it.
#[derive(Debug)]
pub(crate) struct Dir(OwnedFd);

fn dir_flags() -> OFlag {
    OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC
}

/// Why an open failed: a symlink (or something that isn't a folder) where
/// the check saw a folder reads as the swap it most likely is.
fn error(e: Errno) -> io::Error {
    match e {
        Errno::ELOOP | Errno::ENOTDIR => io::Error::other(
            "it changed since it was checked: something on the way to it is a symlink now, or not a folder",
        ),
        e => io::Error::from(e),
    }
}

/// The names of the absolute path `real`, which has no `..`.
fn names(real: &Path) -> io::Result<Vec<&OsStr>> {
    let mut names = Vec::new();
    let mut components = real.components();
    if components.next() != Some(Component::RootDir) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not an absolute path", real.display()),
        ));
    }
    for c in components {
        match c {
            Component::Normal(name) => names.push(name),
            Component::CurDir => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a plain path", real.display()),
                ));
            }
        }
    }
    Ok(names)
}

/// `path`'s folder and file name.
fn split(path: &Path) -> io::Result<(&Path, &OsStr)> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => Ok((parent, name)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} names no file", path.display()),
        )),
    }
}

/// Open the folder `real` (absolute, symlink-free) with no symlink followed
/// on the way.
pub(crate) fn open_dir(real: &Path) -> io::Result<Dir> {
    #[cfg(target_os = "linux")]
    {
        use nix::fcntl::{OpenHow, ResolveFlag, openat2};
        names(real)?;
        let how = OpenHow::new()
            .flags(dir_flags())
            .resolve(ResolveFlag::RESOLVE_NO_SYMLINKS | ResolveFlag::RESOLVE_NO_MAGICLINKS);
        match openat2(AT_FDCWD, real, how) {
            Ok(fd) => return Ok(Dir(fd)),
            // No `openat2` (before Linux 5.6, or a seccomp filter): walk.
            Err(Errno::ENOSYS | Errno::EPERM | Errno::EINVAL | Errno::E2BIG) => {}
            Err(e) => return Err(error(e)),
        }
    }
    walk(real)
}

/// [`open_dir`] one folder at a time from `/`, each with `O_NOFOLLOW`.
pub(crate) fn walk(real: &Path) -> io::Result<Dir> {
    let names = names(real)?;
    let mut dir = Dir(openat(AT_FDCWD, "/", dir_flags(), Mode::empty()).map_err(error)?);
    for name in names {
        dir = dir.dir(name)?;
    }
    Ok(dir)
}

/// Open the file `real` (absolute, symlink-free) to read, with no symlink
/// followed on the way or at the file itself.
pub(crate) fn open_file(real: &Path) -> io::Result<File> {
    let (parent, name) = split(real)?;
    open_dir(parent)?.file(name)
}

/// Replace the file `real` (absolute, symlink-free) with `bytes`
/// atomically, through its folder's handle ([`Dir::write_atomic`]).
pub(crate) fn write_atomic(real: &Path, bytes: &[u8]) -> io::Result<()> {
    let (parent, name) = split(real)?;
    open_dir(parent)?.write_atomic(name, bytes)
}

/// Remove the file `real` (absolute, symlink-free) through its folder's
/// handle; gone already is fine.
pub(crate) fn remove_file(real: &Path) -> io::Result<()> {
    let (parent, name) = split(real)?;
    match open_dir(parent).and_then(|d| d.remove_file(name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// The folder `real` (absolute, symlink-free), made with the folders it
/// needs; and the ones made, outermost first.
pub(crate) fn make_dir_all(real: &Path) -> io::Result<(Dir, Vec<PathBuf>)> {
    match open_dir(real) {
        Ok(dir) => Ok((dir, Vec::new())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let (parent, name) = split(real)?;
            let (parent, mut made) = make_dir_all(parent)?;
            let (dir, new) = parent.make_dir(name)?;
            if new {
                made.push(real.to_path_buf());
            }
            Ok((dir, made))
        }
        Err(e) => Err(e),
    }
}

/// Open the folder `path` following symlinks: for Coqo's own folders (its
/// trash and undo folders), never for a path a mod named.
pub(crate) fn open_own_dir(path: &Path) -> io::Result<Dir> {
    let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC;
    openat(AT_FDCWD, path, flags, Mode::empty())
        .map(Dir)
        .map_err(io::Error::from)
}

/// What [`copy`] may still copy.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limit {
    /// Bytes of files.
    pub bytes: u64,
    /// Entries: files, folders and links.
    pub entries: usize,
}

impl Limit {
    /// No limit.
    pub(crate) fn none() -> Self {
        Self {
            bytes: u64::MAX,
            entries: usize::MAX,
        }
    }
}

/// The kind of file `st` describes.
fn kind(st: &FileStat) -> SFlag {
    SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT
}

/// The permission bits of `st`.
fn permissions(st: &FileStat) -> u32 {
    #[allow(clippy::useless_conversion)] // `mode_t` is `u16` on macOS.
    let mode = u32::from(st.st_mode);
    mode & 0o7777
}

/// Copy `name` in `from` to `to_name` in `to` (which isn't there): a file,
/// a folder with everything in it, or a link as a link. Nothing is
/// followed, so a symlink can't carry the copy's reads elsewhere. `Ok(false)`
/// when `limit` runs out (what was copied stays: remove it).
pub(crate) fn copy(
    from: &Dir,
    name: &OsStr,
    to: &Dir,
    to_name: &OsStr,
    limit: &mut Limit,
) -> io::Result<bool> {
    let Some(entries) = limit.entries.checked_sub(1) else {
        return Ok(false);
    };
    limit.entries = entries;
    let st = from.stat(name)?;
    let kind = kind(&st);
    if kind == SFlag::S_IFLNK {
        let target = readlinkat(from.0.as_fd(), name).map_err(io::Error::from)?;
        symlinkat(target.as_os_str(), to.0.as_fd(), to_name).map_err(io::Error::from)?;
        Ok(true)
    } else if kind == SFlag::S_IFDIR {
        mkdirat(to.0.as_fd(), to_name, Mode::from_bits_truncate(0o700)).map_err(io::Error::from)?;
        let (src, dst) = (from.dir(name)?, to.dir(to_name)?);
        for child in src.names()? {
            if !copy(&src, &child, &dst, &child, limit)? {
                return Ok(false);
            }
        }
        dst.set_permissions(permissions(&st))?;
        Ok(true)
    } else if kind == SFlag::S_IFREG {
        let size = u64::try_from(st.st_size).unwrap_or(u64::MAX);
        let Some(bytes) = limit.bytes.checked_sub(size) else {
            return Ok(false);
        };
        limit.bytes = bytes;
        let mut source = from.file(name)?;
        let mut target = to.create_file(to_name)?;
        io::copy(&mut source, &mut target)?;
        target.set_permissions(Permissions::from_mode(permissions(&st)))?;
        Ok(true)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a file, a folder or a link",
        ))
    }
}

/// Remove the empty folders `made` (outermost first, from
/// [`make_dir_all`]), through their parents' handles.
pub(crate) fn remove_dirs(made: &[PathBuf]) {
    for d in made.iter().rev() {
        if let Ok((parent, name)) = split(d)
            && let Ok(parent) = open_dir(parent)
        {
            let _ = parent.remove_dir(name);
        }
    }
}

impl Dir {
    /// What `name` in this folder is (a symlink itself, not its target).
    pub(crate) fn stat(&self, name: &OsStr) -> io::Result<FileStat> {
        fstatat(self.0.as_fd(), name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(io::Error::from)
    }

    /// Whether `name` in this folder is a folder (not a link to one).
    pub(crate) fn is_dir(&self, name: &OsStr) -> io::Result<bool> {
        self.stat(name).map(|st| kind(&st) == SFlag::S_IFDIR)
    }

    /// Whether the folder at `path`, as the path resolves now, is still
    /// this one: the re-check right before an act that takes a path.
    pub(crate) fn is_at(&self, path: &Path) -> bool {
        match (fstat(self.0.as_fd()), std::fs::metadata(path)) {
            (Ok(st), Ok(meta)) => {
                #[allow(clippy::useless_conversion)] // The types differ by platform.
                let same = u64::from(st.st_dev) == meta.dev() && u64::from(st.st_ino) == meta.ino();
                same
            }
            _ => false,
        }
    }

    /// The names in this folder.
    pub(crate) fn names(&self) -> io::Result<Vec<OsString>> {
        let fd = self.0.try_clone()?;
        let mut dir = nix::dir::Dir::from_fd(fd).map_err(io::Error::from)?;
        let mut names = Vec::new();
        for entry in dir.iter() {
            let entry = entry.map_err(io::Error::from)?;
            let name = entry.file_name().to_bytes();
            if name != b"." && name != b".." {
                names.push(OsStr::from_bytes(name).to_os_string());
            }
        }
        Ok(names)
    }

    /// Set this folder's permission bits.
    fn set_permissions(&self, mode: u32) -> io::Result<()> {
        File::from(self.0.try_clone()?).set_permissions(Permissions::from_mode(mode))
    }

    /// Make the file `name` in this folder, which must not be there; open
    /// it to write.
    pub(crate) fn create_file(&self, name: &OsStr) -> io::Result<File> {
        let flags =
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        openat(self.0.as_fd(), name, flags, Mode::from_bits_truncate(0o666))
            .map(File::from)
            .map_err(io::Error::from)
    }

    /// Make the folder `name` in this one, which must not be there.
    pub(crate) fn create_dir(&self, name: &OsStr) -> io::Result<()> {
        mkdirat(self.0.as_fd(), name, Mode::from_bits_truncate(0o777)).map_err(io::Error::from)
    }

    /// Move `name` in this folder to `to_name` in `to` (a link as a link).
    pub(crate) fn rename(&self, name: &OsStr, to: &Self, to_name: &OsStr) -> io::Result<()> {
        renameat(self.0.as_fd(), name, to.0.as_fd(), to_name).map_err(error)
    }

    /// Remove `name` from this folder, with everything in it if it is a
    /// folder; a link is removed, never followed.
    pub(crate) fn remove_all(&self, name: &OsStr) -> io::Result<()> {
        if self.is_dir(name)? {
            let dir = self.dir(name)?;
            for child in dir.names()? {
                dir.remove_all(&child)?;
            }
            self.remove_dir(name)
        } else {
            self.remove_file(name)
        }
    }

    /// The folder `name` in this one.
    pub(crate) fn dir(&self, name: &OsStr) -> io::Result<Self> {
        openat(self.0.as_fd(), name, dir_flags(), Mode::empty())
            .map(Self)
            .map_err(error)
    }

    /// Make the folder `name` in this one, unless it is there; open it.
    /// Whether it was made.
    pub(crate) fn make_dir(&self, name: &OsStr) -> io::Result<(Self, bool)> {
        let made = match mkdirat(self.0.as_fd(), name, Mode::from_bits_truncate(0o777)) {
            Ok(()) => true,
            Err(Errno::EEXIST) => false,
            Err(e) => return Err(error(e)),
        };
        Ok((self.dir(name)?, made))
    }

    /// The file `name` in this folder, to read; never through a symlink.
    pub(crate) fn file(&self, name: &OsStr) -> io::Result<File> {
        let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        openat(self.0.as_fd(), name, flags, Mode::empty())
            .map(File::from)
            .map_err(error)
    }

    /// Remove the file `name` from this folder (a symlink itself, never
    /// what it points at).
    pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        unlinkat(self.0.as_fd(), name, UnlinkatFlags::NoRemoveDir).map_err(io::Error::from)
    }

    /// Remove the empty folder `name` from this one.
    pub(crate) fn remove_dir(&self, name: &OsStr) -> io::Result<()> {
        unlinkat(self.0.as_fd(), name, UnlinkatFlags::RemoveDir).map_err(io::Error::from)
    }

    /// Replace `name` in this folder with `bytes` atomically, as
    /// the buffers' `write_atomic` does by path: a temporary file
    /// beside it (with its permissions), flushed, then renamed over it. A
    /// symlink at `name` is replaced, not followed.
    pub(crate) fn write_atomic(&self, name: &OsStr, bytes: &[u8]) -> io::Result<()> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let fd = self.0.as_fd();
        // `mode_t` is `u16` on macOS.
        #[allow(clippy::useless_conversion)]
        let mode = match fstatat(fd, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(st) if SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT == SFlag::S_IFREG => {
                u32::from(st.st_mode) & 0o7777
            }
            _ => 0o644,
        };
        let tmp = format!(
            ".{}.coqo-{}-{}.tmp",
            name.to_string_lossy(),
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let flags =
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let result = (|| {
            let mut file = File::from(
                openat(fd, tmp.as_str(), flags, Mode::from_bits_truncate(0o600)).map_err(error)?,
            );
            file.write_all(bytes)?;
            // Exactly the mode, whatever the umask.
            file.set_permissions(Permissions::from_mode(mode))?;
            file.sync_all()?;
            drop(file);
            renameat(fd, tmp.as_str(), fd, name).map_err(error)?;
            // Make the rename itself durable.
            if let Ok(d) = self.0.try_clone() {
                let _ = File::from(d).sync_all();
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = unlinkat(fd, tmp.as_str(), UnlinkatFlags::NoRemoveDir);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::os::unix::fs::symlink;

    use super::*;

    fn tree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(root.join("root/src")).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::fs::write(root.join("root/src/a.rs"), "a").unwrap();
        std::fs::write(root.join("outside/a.rs"), "outside").unwrap();
        (tmp, root.join("root"), root.join("outside"))
    }

    /// Both ways of opening: `openat2` (on Linux) and the walk.
    fn openers() -> [fn(&Path) -> io::Result<Dir>; 2] {
        [open_dir, walk]
    }

    #[test]
    fn a_symlink_anywhere_on_the_way_is_refused() {
        let (_tmp, root, outside) = tree();
        symlink(&outside, root.join("out")).unwrap();
        symlink(root.join("src"), root.join("in")).unwrap();
        for open in openers() {
            assert!(open(&root.join("src")).is_ok());
            for path in [root.join("out"), root.join("in"), root.join("in/x")] {
                let e = open(&path).unwrap_err();
                assert!(
                    e.to_string().contains("symlink") || e.kind() == io::ErrorKind::NotFound,
                    "{}: {e}",
                    path.display()
                );
            }
        }
        // A symlink as the file itself.
        symlink(outside.join("a.rs"), root.join("src/link.rs")).unwrap();
        let e = open_file(&root.join("src/link.rs")).unwrap_err();
        assert!(e.to_string().contains("symlink"), "{e}");
        let mut text = String::new();
        open_file(&root.join("src/a.rs"))
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "a");
    }

    #[test]
    fn relative_and_dotted_paths_are_refused() {
        for open in openers() {
            for path in ["src", "/tmp/../etc"] {
                let e = open(Path::new(path)).unwrap_err();
                assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{path}: {e}");
            }
        }
    }

    /// Opened, then swapped: what was opened is acted on, never what the
    /// path names now.
    #[test]
    fn a_handle_outlives_a_swap() {
        let (_tmp, root, outside) = tree();
        let src = open_dir(&root.join("src")).unwrap();
        std::fs::rename(root.join("src"), root.join("src.old")).unwrap();
        symlink(&outside, root.join("src")).unwrap();
        src.write_atomic(OsStr::new("a.rs"), b"new").unwrap();
        assert_eq!(
            std::fs::read_to_string(outside.join("a.rs")).unwrap(),
            "outside"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("src.old/a.rs")).unwrap(),
            "new"
        );
    }

    #[test]
    fn folders_are_made_and_removed_beneath() {
        let (_tmp, root, outside) = tree();
        let (dir, made) = make_dir_all(&root.join("src/x/y")).unwrap();
        assert_eq!(made, [root.join("src/x"), root.join("src/x/y")]);
        dir.write_atomic(OsStr::new("f.txt"), b"f").unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("src/x/y/f.txt")).unwrap(),
            "f"
        );
        dir.remove_file(OsStr::new("f.txt")).unwrap();
        remove_dirs(&made);
        assert!(!root.join("src/x").exists());
        // A missing folder under a symlink isn't made through it.
        symlink(&outside, root.join("out")).unwrap();
        assert!(make_dir_all(&root.join("out/new")).is_err());
        assert!(!outside.join("new").exists());
    }

    #[test]
    fn an_atomic_write_keeps_the_mode() {
        let (_tmp, root, _outside) = tree();
        let script = root.join("src/run.sh");
        std::fs::write(&script, "old").unwrap();
        std::fs::set_permissions(&script, Permissions::from_mode(0o750)).unwrap();
        let src = open_dir(&root.join("src")).unwrap();
        src.write_atomic(OsStr::new("run.sh"), b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&script).unwrap(), "new");
        let mode = std::fs::metadata(&script).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o750);
        let names: Vec<_> = std::fs::read_dir(root.join("src")).unwrap().collect();
        assert_eq!(names.len(), 2, "no temporary file left: {names:?}");
    }
}
