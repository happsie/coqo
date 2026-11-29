// SPDX-License-Identifier: Apache-2.0

//! The layout of Coqo-managed language server installs (#452, ADR 0045).
//!
//! ```text
//! <data>/language-servers/
//!   <id>/
//!     <version>/        one finished install each (the newest two are kept)
//!     current           the version in use: one line
//!     .staging-*        an install in progress, never used
//!     .trash-*          a folder being removed
//! ```
//!
//! A version folder appears only by a rename of its finished, verified
//! staging folder, so a folder named like a version is always complete.
//! Names starting with `.` are never versions.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// The file naming a server's version in use.
pub const CURRENT_FILE: &str = "current";

/// Whether `name` may be a version folder: one plain, visible path
/// component.
pub fn is_version_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name != CURRENT_FILE
        && !name.contains(['/', '\\', '\0'])
        && name.len() <= 128
}

/// `<root>/<id>`.
pub fn server_dir(root: &Path, id: &str) -> PathBuf {
    root.join(id)
}

/// Compare two versions as people do: runs of digits by value
/// (`1.10` after `1.9`), the rest as text.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        match (a.first(), b.first()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let na = a.iter().take_while(|c| c.is_ascii_digit()).count();
                let nb = b.iter().take_while(|c| c.is_ascii_digit()).count();
                let (da, db) = (&a[..na], &b[..nb]);
                let trim = |d: &[u8]| -> usize { d.iter().take_while(|c| **c == b'0').count() };
                let (ta, tb) = (&da[trim(da)..], &db[trim(db)..]);
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
                a = &a[na..];
                b = &b[nb..];
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(y);
                }
                a = &a[1..];
                b = &b[1..];
            }
        }
    }
}

/// The finished installs of server `id`, oldest first.
pub fn installed_versions(root: &Path, id: &str) -> Vec<String> {
    let mut versions: Vec<String> = std::fs::read_dir(server_dir(root, id))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_version_name(n))
        .collect();
    versions.sort_by(|a, b| compare_versions(a, b));
    versions
}

/// The version `<root>/<id>/current` names, if it is installed.
pub fn current_version(root: &Path, id: &str) -> Option<String> {
    let dir = server_dir(root, id);
    let text = std::fs::read_to_string(dir.join(CURRENT_FILE)).ok()?;
    let v = text.trim();
    (is_version_name(v) && dir.join(v).is_dir()).then(|| v.to_owned())
}

/// Make `version` the one in use: write `current` through a temporary file
/// and a rename, so it is never half-written.
pub fn set_current(root: &Path, id: &str, version: &str) -> std::io::Result<()> {
    if !is_version_name(version) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{version:?} is not a version"),
        ));
    }
    let dir = server_dir(root, id);
    let tmp = dir.join(".current.tmp");
    std::fs::write(&tmp, format!("{version}\n"))?;
    std::fs::rename(&tmp, dir.join(CURRENT_FILE))
}

/// The managed program of `id` to run: the version in use, else `pinned`,
/// else the newest installed; each only when `entry` in it is executable.
pub fn pick(root: &Path, id: &str, pinned: &str, entry: &Path) -> Option<(String, PathBuf)> {
    let dir = server_dir(root, id);
    let usable = |v: &str| {
        let p = dir.join(v).join(entry);
        is_usable(&p).then_some(p)
    };
    if let Some(v) = current_version(root, id)
        && let Some(p) = usable(&v)
    {
        return Some((v, p));
    }
    if is_version_name(pinned)
        && let Some(p) = usable(pinned)
    {
        return Some((pinned.to_owned(), p));
    }
    installed_versions(root, id)
        .into_iter()
        .rev()
        .find_map(|v| usable(&v).map(|p| (v, p)))
}

/// Whether `p` is a program that can run: an executable file.
pub fn is_usable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_sort_as_people_read_them() {
        let mut v = vec![
            "1.10.0",
            "1.9.2",
            "1.63.0",
            "2026-11-23",
            "2026-08-25",
            "v0.9",
            "v0.24.0",
        ];
        v.sort_by(|a, b| compare_versions(a, b));
        assert_eq!(
            v,
            [
                "1.9.2",
                "1.10.0",
                "1.63.0",
                "2026-08-25",
                "2026-11-23",
                "v0.9",
                "v0.24.0"
            ]
        );
    }

    #[test]
    fn hidden_and_odd_names_are_never_versions() {
        for bad in ["", ".staging-1", ".trash-x", "current", "a/b", ".."] {
            assert!(!is_version_name(bad), "{bad}");
        }
        assert!(is_version_name("1.63.0"));
    }

    #[test]
    fn pick_prefers_current_then_pinned_then_newest_and_skips_staging() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let exe = |v: &str| {
            let p = root.join("s").join(v).join("bin");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let entry = Path::new("bin");
        // A half-done install is not a version, even with its program.
        exe(".staging-2");
        assert_eq!(pick(root, "s", "2", entry), None);
        exe("1");
        exe("3");
        assert_eq!(pick(root, "s", "2", entry).unwrap().0, "3");
        exe("2");
        assert_eq!(pick(root, "s", "2", entry).unwrap().0, "2");
        set_current(root, "s", "1").unwrap();
        assert_eq!(pick(root, "s", "2", entry).unwrap().0, "1");
        assert_eq!(installed_versions(root, "s"), ["1", "2", "3"]);
        // `current` naming something gone is ignored.
        std::fs::remove_dir_all(root.join("s/1")).unwrap();
        assert_eq!(current_version(root, "s"), None);
        assert_eq!(pick(root, "s", "2", entry).unwrap().0, "2");
    }
}
