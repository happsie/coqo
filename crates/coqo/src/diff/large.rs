// SPDX-License-Identifier: Apache-2.0

//! Very large diffs (#244): when a diff is "big" the view lists its files
//! first and loads bodies only near the shown file, and files that are
//! huge or generated are not loaded until the reader asks ("Load diff").

use super::source::SourceFile;

/// A diff with more files than this is listed first: the view loads the
/// shown file and a few around it, not every file.
pub const BIG_DIFF_FILES: usize = 40;

/// Files on each side of the shown file a big local diff loads ahead, so
/// stepping with the file keys is instant.
pub const PREFETCH: usize = 2;

/// A file with more changed lines than this waits for "Load diff".
pub const HUGE_LINES: u32 = 4_000;

/// Why a file's diff is not loaded until asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deferral {
    /// A lockfile, a minified bundle or a source map: nobody reads it.
    Generated,
    /// More than [`HUGE_LINES`] changed lines.
    Large(u32),
}

impl Deferral {
    /// What the placeholder says.
    pub fn message(self) -> String {
        match self {
            Deferral::Generated => "Generated file, not loaded".to_owned(),
            Deferral::Large(n) => format!("Large diff, {n} changed lines, not loaded"),
        }
    }
}

/// Whether `file`'s diff waits for the reader, and why.
pub fn deferral(file: &SourceFile) -> Option<Deferral> {
    if file.binary {
        return None;
    }
    if generated(&file.path) {
        return Some(Deferral::Generated);
    }
    let lines = file.additions.saturating_add(file.deletions);
    (lines > HUGE_LINES).then_some(Deferral::Large(lines))
}

/// Lockfiles, minified assets and other output of a tool.
pub fn generated(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    const LOCKS: &[&str] = &[
        "package-lock.json",
        "npm-shrinkwrap.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "bun.lock",
        "cargo.lock",
        "go.sum",
        "gemfile.lock",
        "composer.lock",
        "poetry.lock",
        "pipfile.lock",
        "uv.lock",
        "gradle.lockfile",
        "flake.lock",
        "pubspec.lock",
        "packages.lock.json",
    ];
    const SUFFIXES: &[&str] = &[
        ".lock",
        ".min.js",
        ".min.css",
        ".min.mjs",
        ".js.map",
        ".css.map",
        ".bundle.js",
        ".pb.go",
        ".snap",
    ];
    LOCKS.contains(&name.as_str()) || SUFFIXES.iter().any(|s| name.ends_with(s))
}
