// SPDX-License-Identifier: Apache-2.0

//! `git blame`: which commit last changed each line, from the user's `git`
//! (`git blame --porcelain`), so it is exactly what `git blame` says,
//! `.git-blame-ignore-revs` and `blame.*` settings included (ADR 0040).

use std::collections::{BTreeMap, HashMap};

use gix::bstr::ByteSlice as _;

use crate::{ErrorKind, GitError, Repo, Result, check_path};

/// The file git's own tools (and GitHub) read the commits to skip from.
pub const IGNORE_REVS_FILE: &str = ".git-blame-ignore-revs";

/// Consecutive lines last changed by one commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameHunk {
    /// 1-based first line in the blamed file.
    pub start: u32,
    /// Lines in the hunk.
    pub lines: u32,
    /// 1-based first line in the file as that commit left it.
    pub orig_start: u32,
    /// The commit.
    pub oid: String,
    /// The file's path in that commit, if it was renamed since.
    pub orig_path: Option<String>,
    /// The commit's parent the lines are blamed past (`previous` in the
    /// porcelain): blame it at `previous_path` to see what was there
    /// before. `None` for lines a root commit (or a boundary) added.
    pub previous: Option<String>,
    /// The file's path in `previous`.
    pub previous_path: Option<String>,
}

/// A commit that blame points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameCommit {
    /// Its id.
    pub oid: String,
    /// The author's name.
    pub author: String,
    /// The author's email.
    pub email: String,
    /// The author time, in Unix seconds.
    pub time: i64,
    /// The message's first line.
    pub summary: String,
}

/// A file's blame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blame {
    /// The revision blamed (its commit id).
    pub rev: String,
    /// Lines in the file.
    pub line_count: u32,
    /// Hunks in line order, covering every line.
    pub hunks: Vec<BlameHunk>,
    /// The commits the hunks name, by id.
    pub commits: BTreeMap<String, BlameCommit>,
    /// The file's lines at `rev`, without their line breaks, if asked for.
    pub text: Option<Vec<String>>,
    /// Commits were skipped as `.git-blame-ignore-revs` lists them.
    pub ignored_revs: bool,
}

impl Repo {
    /// `git blame --porcelain rev -- path` (`rev` defaults to `HEAD`),
    /// following renames as git does. Uncommitted changes are not blamed.
    /// The commits a work tree's `.git-blame-ignore-revs` lists are
    /// skipped, on top of the user's `blame.ignoreRevsFile`. With `text`,
    /// the file's lines at `rev` come along.
    pub fn blame(&self, path: &str, rev: Option<&str>, text: bool) -> Result<Blame> {
        check_path(path)?;
        let repo = self.gix();
        let rev = rev.unwrap_or("HEAD");
        let commit = repo
            .rev_parse_single(rev)
            .map_err(GitError::other)
            .and_then(|id| id.object().map_err(GitError::other))
            .and_then(|o| o.peel_to_commit().map_err(GitError::other))
            .map_err(|e| {
                GitError::new(
                    ErrorKind::NotFound,
                    format!("unknown revision {rev:?}: {e}"),
                )
            })?;
        let in_tree = commit
            .tree()
            .ok()
            .and_then(|t| t.lookup_entry_by_path(path).ok().flatten())
            .is_some_and(|e| !e.mode().is_tree());
        if !in_tree {
            return Err(GitError::new(
                ErrorKind::NotFound,
                format!("{path} is not in {rev}"),
            ));
        }
        let oid = commit.id.to_string();
        // The id, never the user's spelling: it can't be taken for an
        // option.
        let mut args = vec!["blame".to_owned(), "--porcelain".to_owned()];
        let ignore = self.workdir().join(IGNORE_REVS_FILE);
        let mut ignored_revs = ignore.is_file();
        if ignored_revs {
            args.push("--ignore-revs-file".to_owned());
            args.push(ignore.to_string_lossy().into_owned());
        }
        args.extend([oid.clone(), "--".to_owned(), path.to_owned()]);
        let out = match self.git(&args, None) {
            Ok(out) => out,
            // A list git can't read (a typo in a hash: "invalid object
            // name") must not take blame away: blame without it, as before
            // the file existed. Anything else fails again here.
            Err(_) if ignored_revs => {
                ignored_revs = false;
                self.git(["blame", "--porcelain", &oid, "--", path], None)?
            }
            Err(e) => return Err(e),
        };
        let mut blame = parse_porcelain(&out, path, text);
        blame.rev = oid;
        blame.ignored_revs = ignored_revs;
        Ok(blame)
    }
}

/// What the porcelain says about a commit, kept for its later hunks.
#[derive(Default)]
struct Seen {
    filename: Option<String>,
    previous: Option<(String, String)>,
}

/// Parse `git blame --porcelain` output of `path`.
fn parse_porcelain(out: &[u8], path: &str, keep_text: bool) -> Blame {
    let mut commits: BTreeMap<String, BlameCommit> = BTreeMap::new();
    let mut seen: HashMap<String, Seen> = HashMap::new();
    let mut hunks: Vec<BlameHunk> = Vec::new();
    let mut text = keep_text.then(Vec::new);
    let mut line_count = 0u32;
    // The group being read: (oid, orig line, final line, lines).
    let mut current: Option<(String, u32, u32, u32)> = None;
    for line in out.lines() {
        if let Some(content) = line.strip_prefix(b"\t") {
            line_count += 1;
            if let Some(text) = text.as_mut() {
                let content = content.strip_suffix(b"\r").unwrap_or(content);
                text.push(content.to_str_lossy().into_owned());
            }
            continue;
        }
        let line = line.to_str_lossy();
        let mut parts = line.split(' ');
        let first = parts.next().unwrap_or_default();
        if first.len() >= 40 && first.bytes().all(|b| b.is_ascii_hexdigit()) {
            let nums: Vec<u32> = parts.filter_map(|p| p.parse().ok()).collect();
            if let [orig, fin, count] = nums[..] {
                // A new group: `<oid> <orig> <final> <lines>`.
                current = Some((first.to_owned(), orig, fin, count));
                hunks.push(BlameHunk {
                    start: fin,
                    lines: count,
                    orig_start: orig,
                    oid: first.to_owned(),
                    orig_path: None,
                    previous: None,
                    previous_path: None,
                });
                commits
                    .entry(first.to_owned())
                    .or_insert_with(|| BlameCommit {
                        oid: first.to_owned(),
                        author: String::new(),
                        email: String::new(),
                        time: 0,
                        summary: String::new(),
                    });
            }
            continue;
        }
        let Some((oid, ..)) = current.as_ref() else {
            continue;
        };
        let value = line
            .split_once(' ')
            .map(|(_, v)| v.to_owned())
            .unwrap_or_default();
        let commit = commits.get_mut(oid).expect("added with its group");
        match first {
            "author" => commit.author = value.trim().to_owned(),
            "author-mail" => {
                commit.email = value
                    .trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_owned();
            }
            "author-time" => commit.time = value.trim().parse().unwrap_or(0),
            "summary" => commit.summary = value,
            "previous" => {
                if let Some((prev, prev_path)) = value.split_once(' ') {
                    seen.entry(oid.clone()).or_default().previous =
                        Some((prev.to_owned(), unquote(prev_path)));
                }
            }
            "filename" => seen.entry(oid.clone()).or_default().filename = Some(unquote(&value)),
            _ => {}
        }
        // The details of a group's commit come before its first line, so
        // the hunk just pushed is the one they describe.
        if matches!(first, "previous" | "filename")
            && let Some(hunk) = hunks.last_mut()
        {
            let s = &seen[oid];
            hunk.orig_path = s.filename.clone().filter(|f| f != path);
            hunk.previous = s.previous.as_ref().map(|(p, _)| p.clone());
            hunk.previous_path = s.previous.as_ref().map(|(_, p)| p.clone());
        }
    }
    // Later groups of a commit carry no details: they are the commit's.
    for hunk in &mut hunks {
        if hunk.orig_path.is_none()
            && hunk.previous.is_none()
            && let Some(s) = seen.get(&hunk.oid)
        {
            hunk.orig_path = s.filename.clone().filter(|f| f != path);
            hunk.previous = s.previous.as_ref().map(|(p, _)| p.clone());
            hunk.previous_path = s.previous.as_ref().map(|(_, p)| p.clone());
        }
    }
    // Git splits a commit's run where its source lines jump; one hunk per
    // run of the same commit and contiguous source lines, as before.
    let mut merged: Vec<BlameHunk> = Vec::with_capacity(hunks.len());
    for h in hunks {
        if let Some(last) = merged.last_mut()
            && last.oid == h.oid
            && last.orig_path == h.orig_path
            && last.start + last.lines == h.start
            && last.orig_start + last.lines == h.orig_start
        {
            last.lines += h.lines;
            continue;
        }
        merged.push(h);
    }
    Blame {
        rev: String::new(),
        line_count,
        hunks: merged,
        commits,
        text,
        ignored_revs: false,
    }
}

/// A path as the porcelain prints it: C-quoted when it has unusual bytes.
pub(crate) fn unquote(path: &str) -> String {
    let Some(inner) = path.strip_prefix('"').and_then(|p| p.strip_suffix('"')) else {
        return path.to_owned();
    };
    let mut out = Vec::with_capacity(inner.len());
    let mut bytes = inner.bytes().peekable();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        match bytes.next() {
            Some(b'n') => out.push(b'\n'),
            Some(b't') => out.push(b'\t'),
            Some(b'r') => out.push(b'\r'),
            Some(b'"') => out.push(b'"'),
            Some(b'\\') => out.push(b'\\'),
            Some(d @ b'0'..=b'7') => {
                let mut n = u32::from(d - b'0');
                for _ in 0..2 {
                    if let Some(&d @ b'0'..=b'7') = bytes.peek() {
                        n = n * 8 + u32::from(d - b'0');
                        bytes.next();
                    }
                }
                out.push(u8::try_from(n).unwrap_or(b'?'));
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_paths_unquote() {
        assert_eq!(unquote("plain name.txt"), "plain name.txt");
        assert_eq!(unquote("\"tab\\there\""), "tab\there");
        assert_eq!(unquote("\"caf\\303\\251.txt\""), "café.txt");
    }
}
