// SPDX-License-Identifier: Apache-2.0

//! A file's history (`git log --follow`) and a line range's (`git log -L`),
//! from the user's `git`: `gix` has neither rename following for one path
//! nor line-range tracking (ADR 0040).

use gix::bstr::ByteSlice as _;

use crate::{
    ErrorKind, GitError, GraphRow, LogCommit, LogPage, Repo, Result, blame::unquote, check_path,
    log::MAX_PAGE,
};

/// Fields of one commit, after a record separator: id, parents, author,
/// email, author time, summary.
const FORMAT: &str = "--format=%x1e%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%s";

/// What [`Repo::history`] lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryOptions {
    /// The file (repository-relative) at `rev`.
    pub path: String,
    /// Where to start; `HEAD` when `None`.
    pub rev: Option<String>,
    /// 1-based first and last line (inclusive) of the file at `rev`: only
    /// the commits that changed them (`git log -L`).
    pub lines: Option<(u32, u32)>,
    /// Commits to skip, for paging.
    pub skip: usize,
    /// Commits to return (at most [`MAX_PAGE`]).
    pub limit: usize,
}

impl Repo {
    /// The commits that changed `path` (following renames), or the lines
    /// `lines` of it, newest first. Each commit's `path` is the file's
    /// path in that commit. There is no graph: rows are a list.
    pub fn history(&self, options: &HistoryOptions) -> Result<LogPage> {
        let path = options.path.as_str();
        check_path(path)?;
        let repo = self.gix();
        let rev = options.rev.as_deref().unwrap_or("HEAD");
        let commit = match repo.rev_parse_single(rev) {
            Ok(id) => id
                .object()
                .map_err(GitError::other)
                .and_then(|o| o.peel_to_commit().map_err(GitError::other))
                .map_err(|e| GitError::new(ErrorKind::NotFound, format!("{rev:?}: {e}")))?,
            // An unborn HEAD has no history yet.
            Err(_) if options.rev.is_none() && repo.head_id().is_err() => {
                return Ok(LogPage {
                    commits: Vec::new(),
                    more: false,
                });
            }
            Err(e) => {
                return Err(GitError::new(
                    ErrorKind::NotFound,
                    format!("unknown revision {rev:?}: {e}"),
                ));
            }
        };
        let limit = options.limit.clamp(1, MAX_PAGE);
        // The id, never the user's spelling: it can't be taken for an
        // option.
        let oid = commit.id.to_string();
        let mut args: Vec<String> = ["-c", "core.quotePath=false", "log", FORMAT]
            .map(str::to_owned)
            .to_vec();
        // Not `--skip`: with `--follow` it counts commits before the path
        // filter, so pages would miss commits. Skip here instead.
        args.push(format!("-n{}", options.skip + limit + 1));
        match options.lines {
            Some((start, end)) => {
                if start == 0 || end < start {
                    return Err(GitError::new(
                        ErrorKind::Invalid,
                        format!("not a line range: {start} to {end}"),
                    ));
                }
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
                // Through renames, as `--follow` does, whatever
                // `diff.renames` says.
                args.push("-M".to_owned());
                args.push(format!("-L{start},{end}:{path}"));
                args.push(oid);
            }
            None => {
                args.extend(["--follow".to_owned(), "--name-status".to_owned(), oid]);
                args.extend(["--".to_owned(), path.to_owned()]);
            }
        }
        let out = self.git(&args, None).map_err(|e| {
            // `-L` past the file's end: git says so; it is the caller's.
            if e.message.contains("has only") {
                GitError::new(ErrorKind::Invalid, e.message)
            } else {
                e
            }
        })?;
        let decorations = self.decorations()?;
        let mut commits = parse(&out, path, options.lines.is_some());
        commits.drain(..options.skip.min(commits.len()));
        for c in &mut commits {
            if let Ok(id) = gix::ObjectId::from_hex(c.oid.as_bytes()) {
                c.refs = decorations.get(&id).cloned().unwrap_or_default();
            }
        }
        let more = commits.len() > limit;
        commits.truncate(limit);
        Ok(LogPage { commits, more })
    }

    /// The commits from `HEAD` (or `rev`) whose message, author or changed
    /// paths contain `text`, ignoring case, newest first (#439). Rows have
    /// no graph: the matches aren't a connected history.
    pub fn search_log(&self, options: &SearchOptions) -> Result<LogPage> {
        let text = options.text.trim();
        if text.is_empty() {
            return Err(GitError::new(ErrorKind::Invalid, "nothing to search for"));
        }
        let repo = self.gix();
        let rev = options.rev.as_deref().unwrap_or("HEAD");
        let commit = match repo.rev_parse_single(rev) {
            Ok(id) => id
                .object()
                .map_err(GitError::other)
                .and_then(|o| o.peel_to_commit().map_err(GitError::other))
                .map_err(|e| GitError::new(ErrorKind::NotFound, format!("{rev:?}: {e}")))?,
            Err(_) if options.rev.is_none() && repo.head_id().is_err() => {
                return Ok(LogPage {
                    commits: Vec::new(),
                    more: false,
                });
            }
            Err(e) => {
                return Err(GitError::new(
                    ErrorKind::NotFound,
                    format!("unknown revision {rev:?}: {e}"),
                ));
            }
        };
        let limit = options.limit.clamp(1, MAX_PAGE);
        let mut args: Vec<String> = vec!["log".into(), FORMAT.into()];
        args.push(format!("-n{}", options.skip + limit + 1));
        let pathspec = match options.field {
            SearchField::Message => {
                args.extend(["--regexp-ignore-case".into(), "--fixed-strings".into()]);
                args.push(format!("--grep={text}"));
                None
            }
            SearchField::Author => {
                args.extend(["--regexp-ignore-case".into(), "--fixed-strings".into()]);
                args.push(format!("--author={text}"));
                None
            }
            // Any path containing the text, whatever its case: a pathspec
            // with `*` around it (which crosses `/`), its own wildcards
            // escaped.
            SearchField::Path => {
                let mut escaped = String::new();
                for ch in text.chars() {
                    if matches!(ch, '*' | '?' | '[' | ']' | '\\') {
                        escaped.push('\\');
                    }
                    escaped.push(ch);
                }
                Some(format!(":(icase)*{escaped}*"))
            }
        };
        args.push(commit.id.to_string());
        if let Some(spec) = pathspec {
            args.extend(["--".to_owned(), spec]);
        }
        let out = self.git(&args, None)?;
        let decorations = self.decorations()?;
        let mut commits = parse(&out, "", false);
        commits.drain(..options.skip.min(commits.len()));
        for c in &mut commits {
            c.path = None;
            if let Ok(id) = gix::ObjectId::from_hex(c.oid.as_bytes()) {
                c.refs = decorations.get(&id).cloned().unwrap_or_default();
            }
        }
        let more = commits.len() > limit;
        commits.truncate(limit);
        Ok(LogPage { commits, more })
    }
}

/// What [`Repo::search_log`] looks in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchField {
    /// The whole message.
    Message,
    /// The author's name and email.
    Author,
    /// The paths the commit changed.
    Path,
}

/// What [`Repo::search_log`] lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchOptions {
    pub field: SearchField,
    /// Looked for as is (not a pattern), ignoring case.
    pub text: String,
    /// Where to start; `HEAD` when `None`.
    pub rev: Option<String>,
    /// Matches to skip, for paging.
    pub skip: usize,
    /// Matches to return (at most [`MAX_PAGE`]).
    pub limit: usize,
}

/// The commits of `git log FORMAT` with `--name-status` (a file's history)
/// or `-L` (a patch per commit): the file's path in each commit from the
/// names, carried back through renames.
fn parse(out: &[u8], path: &str, patches: bool) -> Vec<LogCommit> {
    let mut commits = Vec::new();
    // The file's path in the commits not seen yet (older ones).
    let mut current = path.to_owned();
    for record in out.split_str("\x1e").skip(1) {
        let record = record.to_str_lossy();
        let (header, rest) = record.split_once('\n').unwrap_or((&record, ""));
        let fields: Vec<&str> = header.split('\x1f').collect();
        if fields.len() < 6 {
            continue;
        }
        let mut here = None;
        let mut older = None;
        if patches {
            // `+++ b/<path>` names the file in this commit.
            for line in rest.lines() {
                if let Some(name) = line.strip_prefix("+++ ") {
                    let name = unquote(name);
                    if let Some(name) = name.strip_prefix("b/") {
                        here = Some(name.to_owned());
                    }
                } else if let Some(name) = line.strip_prefix("--- ") {
                    let name = unquote(name);
                    if let Some(name) = name.strip_prefix("a/") {
                        older = Some(name.to_owned());
                    }
                }
            }
        } else {
            for line in rest.lines().filter(|l| !l.is_empty()) {
                let parts: Vec<&str> = line.split('\t').collect();
                match parts.as_slice() {
                    [status, old, new] if status.starts_with('R') || status.starts_with('C') => {
                        here = Some(unquote(new));
                        older = Some(unquote(old));
                    }
                    [_, name] => here = Some(unquote(name)),
                    _ => {}
                }
            }
        }
        let path_here = here.unwrap_or_else(|| current.clone());
        if let Some(older) = older {
            current = older;
        } else {
            current = path_here.clone();
        }
        commits.push(LogCommit {
            oid: fields[0].to_owned(),
            parents: fields[1].split_whitespace().map(str::to_owned).collect(),
            author: fields[2].trim().to_owned(),
            email: fields[3].trim().to_owned(),
            time: fields[4].trim().parse().unwrap_or_default(),
            summary: fields[5..].join("\x1f").trim_end().to_owned(),
            refs: Vec::new(),
            graph: GraphRow::default(),
            path: Some(path_here),
        });
    }
    commits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_carry_back_through_a_rename() {
        let out = b"\x1eccc\x1fbbb\x1fDee\x1fd@x\x1f30\x1fEdit\n\nM\tsrc/app.rs\n\
\x1ebbb\x1faaa\x1fAda\x1fa@x\x1f20\x1fRename\n\nR100\tsrc/old.rs\tsrc/app.rs\n\
\x1em\x1fx y\x1fCy\x1fc@x\x1f15\x1fMerge\n\
\x1eaaa\x1f\x1fAda\x1fa@x\x1f10\x1fAdd\n\nA\tsrc/old.rs\n";
        let commits = parse(out, "src/app.rs", false);
        let paths: Vec<_> = commits.iter().map(|c| c.path.as_deref().unwrap()).collect();
        assert_eq!(
            paths,
            ["src/app.rs", "src/app.rs", "src/old.rs", "src/old.rs"]
        );
        assert_eq!(commits[2].parents, ["x", "y"]);
        assert!(commits[3].parents.is_empty());
        assert_eq!(commits[0].time, 30);
    }
}
