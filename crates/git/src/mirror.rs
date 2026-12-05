// SPDX-License-Identifier: Apache-2.0

//! Bare clones Coqo keeps for itself, not for a work tree: a mod's
//! repository under `<data>/mods/repos/` (ADR 0055). Nothing in one is ever
//! checked out or run; Coqo fetches into it, reads objects from it, and
//! exports a commit's files with `git archive`.
//!
//! Network operations follow ADR 0034, as fetch and clone do: the user's
//! own `git`, never prompting, output [redacted](crate::redact), and URLs
//! checked with [`check_remote_url`](crate::check_remote_url). The URL is
//! given to every fetch; the clone has no remote of its own, so two
//! spellings of one repository can share it.
//!
//! **Exports are the tree, byte for byte.** A new clone gets an
//! `info/attributes` that unsets every attribute `git archive` would act
//! on: `export-ignore`, `export-subst`, filters (an LFS smudge, say),
//! end-of-line conversion, `ident` and `working-tree-encoding`. It takes
//! precedence over the repository's own `.gitattributes`.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::cli::{failure, run};
use crate::remote::{
    RedactedOutput, check_remote_url, network_error, own_ssh_in_env, prompt_free_env,
};
use crate::{ErrorKind, Git, GitError, Result};

/// The attributes every export ignores (see the module docs).
const ATTRIBUTES: &str = "# Written by Coqo: exports are the commit's files, unchanged.\n\
* -export-ignore -export-subst -filter -text -eol -ident -working-tree-encoding\n";

/// At most this much of what follows an archive's end is read before
/// `git archive` is stopped (it pads the archive to whole records).
const TRAILER: u64 = 1024 * 1024;

/// A bare clone (see the module docs).
#[derive(Clone, Debug)]
pub struct Mirror {
    program: PathBuf,
    dir: PathBuf,
}

/// What `git ls-remote` said about a repository.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteRefs {
    /// The branch the remote's `HEAD` names, without `refs/heads/`; none
    /// for an empty repository, or a server that doesn't say.
    pub default_branch: Option<String>,
    /// The refs asked for that exist: full name and object id.
    pub refs: Vec<(String, String)>,
}

/// One entry of a recursive tree listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    /// The git mode: `100644`, `100755`, `120000` (a symlink), `160000` (a
    /// submodule).
    pub mode: String,
    /// The object id.
    pub oid: String,
    /// The blob's size in bytes; none for a submodule.
    pub size: Option<u64>,
    /// The path, relative to the listed tree.
    pub path: String,
}

impl TreeEntry {
    /// A regular file (executable or not).
    pub fn is_file(&self) -> bool {
        matches!(self.mode.as_str(), "100644" | "100755" | "100664")
    }
}

/// A commit's time and subject.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitInfo {
    /// When it was committed, in seconds since 1970.
    pub committed: i64,
    /// Its message's first line.
    pub subject: String,
}

impl Git {
    /// The bare clone at `dir` (absolute), made when it doesn't exist yet.
    /// Its parent folders are created.
    pub fn mirror(&self, dir: &Path) -> Result<Mirror> {
        if !dir.is_absolute() {
            return Err(GitError::new(
                ErrorKind::Invalid,
                format!("{} is not absolute", dir.display()),
            ));
        }
        let mirror = Mirror {
            program: self.options.program.clone(),
            dir: dir.to_owned(),
        };
        if !dir.join("HEAD").is_file() {
            std::fs::create_dir_all(dir).map_err(GitError::other)?;
            let args: [&OsStr; 4] = [
                OsStr::new("init"),
                OsStr::new("--bare"),
                OsStr::new("--quiet"),
                dir.as_os_str(),
            ];
            let out = run(&mirror.program, dir, args, None, &[])?;
            if !out.status.success() {
                return Err(GitError::new(ErrorKind::Command, failure(&out)));
            }
        }
        let info = dir.join("info");
        std::fs::create_dir_all(&info).map_err(GitError::other)?;
        let attributes = info.join("attributes");
        if std::fs::read_to_string(&attributes).ok().as_deref() != Some(ATTRIBUTES) {
            std::fs::write(&attributes, ATTRIBUTES).map_err(GitError::other)?;
        }
        Ok(mirror)
    }
}

impl Mirror {
    /// The clone's folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `git --git-dir=<dir> args…`; what it printed.
    fn output<I, S>(&self, args: I, env: &[(&str, Option<&OsStr>)]) -> Result<std::process::Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut all: Vec<std::ffi::OsString> = vec![{
            let mut a = std::ffi::OsString::from("--git-dir=");
            a.push(&self.dir);
            a
        }];
        all.extend(args.into_iter().map(|a| a.as_ref().to_owned()));
        run(&self.program, &self.dir, all, None, env)
    }

    /// A local command: its stdout, or what it said as the error.
    fn local<I, S>(&self, args: I) -> Result<Vec<u8>>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let out = self.output(args, &[])?;
        if out.status.success() {
            return Ok(out.stdout);
        }
        Err(GitError::new(
            ErrorKind::Command,
            crate::redact(&failure(&out)),
        ))
    }

    /// A network command, never prompting; its redacted output. Errors
    /// name the repository as `name`.
    fn net(&self, args: &[&OsStr], name: &str) -> Result<RedactedOutput> {
        let own_ssh = own_ssh_in_env() || {
            let out = self.output(["config", "--get", "core.sshCommand"], &[])?;
            !out.stdout.trim_ascii().is_empty()
        };
        let out = self.output(args, &prompt_free_env(own_ssh))?;
        let out = RedactedOutput::of(&out);
        if !out.success {
            return Err(network_error(name, out.said()));
        }
        Ok(out)
    }

    /// `git ls-remote --symref <url> HEAD <patterns>…`: the remote's
    /// default branch and the refs among `patterns` (full names) it has.
    pub fn ls_remote(&self, url: &str, patterns: &[String], name: &str) -> Result<RemoteRefs> {
        check_remote_url(url)?;
        let mut args: Vec<&OsStr> = vec![
            OsStr::new("ls-remote"),
            OsStr::new("--symref"),
            OsStr::new("--"),
            OsStr::new(url),
            OsStr::new("HEAD"),
        ];
        args.extend(patterns.iter().map(OsStr::new));
        let out = self.net(&args, name)?;
        let mut refs = RemoteRefs::default();
        for line in out.stdout.lines() {
            let Some((left, right)) = line.split_once('\t') else {
                continue;
            };
            if let Some(target) = left.strip_prefix("ref: ") {
                if right == "HEAD" {
                    refs.default_branch = target.strip_prefix("refs/heads/").map(str::to_owned);
                }
            } else if right != "HEAD" && patterns.iter().any(|p| p == right) {
                refs.refs.push((right.to_owned(), left.to_owned()));
            }
        }
        Ok(refs)
    }

    /// `git fetch --no-tags --force -- <url> <refspecs>…`. A fetch changes
    /// nothing but this clone.
    pub fn fetch(&self, url: &str, refspecs: &[String], name: &str) -> Result<()> {
        check_remote_url(url)?;
        for spec in refspecs {
            if spec.starts_with('-') || spec.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(GitError::new(
                    ErrorKind::Invalid,
                    format!("not a refspec: {spec:?}"),
                ));
            }
        }
        let mut args: Vec<&OsStr> = vec![
            OsStr::new("fetch"),
            OsStr::new("--quiet"),
            OsStr::new("--no-tags"),
            OsStr::new("--no-write-fetch-head"),
            OsStr::new("--force"),
            OsStr::new("--"),
            OsStr::new(url),
        ];
        args.extend(refspecs.iter().map(OsStr::new));
        self.net(&args, name).map(drop)
    }

    /// Point the clone's `HEAD` at `refs/heads/<branch>` (the remote's
    /// default branch, as last seen).
    pub fn set_head(&self, branch: &str) -> Result<()> {
        crate::cli::check_ref_arg(branch)?;
        self.local(["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")])
            .map(drop)
    }

    /// The branch the clone's `HEAD` names, without `refs/heads/`.
    pub fn head_branch(&self) -> Option<String> {
        let out = self.local(["symbolic-ref", "--quiet", "HEAD"]).ok()?;
        String::from_utf8_lossy(&out)
            .trim()
            .strip_prefix("refs/heads/")
            .map(str::to_owned)
    }

    /// The commit `rev` names in the clone, 40 hex digits; none when it
    /// names none.
    pub fn commit_of(&self, rev: &str) -> Result<Option<String>> {
        crate::cli::check_ref_arg(rev)?;
        let out = self.output(
            [
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{rev}^{{commit}}"),
            ],
            &[],
        )?;
        if !out.status.success() {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned()))
    }

    /// Whether `<commit>:<path>` is a folder.
    pub fn is_tree(&self, commit: &str, path: &str) -> Result<bool> {
        crate::cli::check_ref_arg(commit)?;
        let out = self.output(["cat-file", "-t", &format!("{commit}:{path}")], &[])?;
        Ok(out.status.success() && out.stdout.trim_ascii() == b"tree")
    }

    /// When `commit` was committed, and its subject.
    pub fn commit_info(&self, commit: &str) -> Result<CommitInfo> {
        crate::cli::check_ref_arg(commit)?;
        let out = self.local(["show", "-s", "--format=%ct%x00%s", commit, "--"])?;
        let text = String::from_utf8_lossy(&out);
        let (time, subject) = text
            .trim_end_matches('\n')
            .split_once('\0')
            .ok_or_else(|| {
                GitError::new(ErrorKind::Other, format!("git show {commit} said {text:?}"))
            })?;
        Ok(CommitInfo {
            committed: time.trim().parse().map_err(GitError::other)?,
            subject: subject.to_owned(),
        })
    }

    /// Whether `ancestor` is `descendant` or one of its ancestors
    /// (`git merge-base --is-ancestor`).
    pub fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool> {
        crate::cli::check_ref_arg(ancestor)?;
        crate::cli::check_ref_arg(descendant)?;
        let out = self.output(["merge-base", "--is-ancestor", ancestor, descendant], &[])?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(GitError::new(
                ErrorKind::Command,
                crate::redact(&failure(&out)),
            )),
        }
    }

    /// A branch or tag of the clone that contains `commit` (full name),
    /// if any: [`Self::is_ancestor`] of every `refs/heads/*` and
    /// `refs/tags/*` at once (`git for-each-ref --contains`). A commit that
    /// was fetched by its id alone has none.
    pub fn ref_containing(&self, commit: &str) -> Result<Option<String>> {
        crate::cli::check_ref_arg(commit)?;
        let out = self.local([
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            "--contains",
            commit,
            "refs/heads/",
            "refs/tags/",
        ])?;
        let name = String::from_utf8_lossy(&out).trim().to_owned();
        Ok((!name.is_empty()).then_some(name))
    }

    /// How many commits `to` has that `from` hasn't (`git rev-list --count
    /// from..to`), counting only those that change something under `path`
    /// when given.
    pub fn count_commits(&self, from: &str, to: &str, path: Option<&str>) -> Result<u32> {
        crate::cli::check_ref_arg(from)?;
        crate::cli::check_ref_arg(to)?;
        let range = format!("{from}..{to}");
        let mut args = vec!["rev-list", "--count", range.as_str(), "--"];
        args.extend(path);
        let out = self.local(args)?;
        String::from_utf8_lossy(&out)
            .trim()
            .parse()
            .map_err(GitError::other)
    }

    /// `git ls-remote --tags <url>`: every tag and the commit it points at
    /// (an annotated tag's peeled commit), by name without `refs/tags/`.
    pub fn remote_tags(&self, url: &str, name: &str) -> Result<Vec<(String, String)>> {
        check_remote_url(url)?;
        let args: Vec<&OsStr> = vec![
            OsStr::new("ls-remote"),
            OsStr::new("--tags"),
            OsStr::new("--"),
            OsStr::new(url),
        ];
        let out = self.net(&args, name)?;
        let mut tags: Vec<(String, String)> = Vec::new();
        for line in out.stdout.lines() {
            let Some((oid, full)) = line.split_once('\t') else {
                continue;
            };
            let Some(tag) = full.strip_prefix("refs/tags/") else {
                continue;
            };
            match tag.strip_suffix("^{}") {
                // The peeled line follows its tag's own: it wins.
                Some(plain) => match tags.iter_mut().find(|(n, _)| n == plain) {
                    Some(entry) => entry.1 = oid.to_owned(),
                    None => tags.push((plain.to_owned(), oid.to_owned())),
                },
                None => tags.push((tag.to_owned(), oid.to_owned())),
            }
        }
        Ok(tags)
    }

    /// Every blob and submodule under `<commit>:<path>` (`path` empty: the
    /// whole tree), recursively, with paths relative to it.
    pub fn tree(&self, commit: &str, path: &str) -> Result<Vec<TreeEntry>> {
        crate::cli::check_ref_arg(commit)?;
        let out = self.local(["ls-tree", "-r", "-l", "-z", &format!("{commit}:{path}")])?;
        let mut entries = Vec::new();
        for record in out.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let record = String::from_utf8_lossy(record);
            let Some((meta, path)) = record.split_once('\t') else {
                continue;
            };
            let mut parts = meta.split_whitespace();
            let (Some(mode), Some(_kind), Some(oid), Some(size)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            entries.push(TreeEntry {
                mode: mode.to_owned(),
                oid: oid.to_owned(),
                size: size.parse().ok(),
                path: path.to_owned(),
            });
        }
        Ok(entries)
    }

    /// The bytes of the blob `oid`.
    pub fn blob(&self, oid: &str) -> Result<Vec<u8>> {
        crate::cli::check_ref_arg(oid)?;
        self.local(["cat-file", "blob", oid])
    }

    /// `git archive --format=tar <treeish>`, streamed into `consume`. When
    /// `consume` fails, its error is the result (`git` is stopped); when it
    /// succeeds and `git` failed, `git`'s error is.
    pub fn archive<T, E>(
        &self,
        treeish: &str,
        consume: impl FnOnce(&mut dyn Read) -> std::result::Result<T, E>,
    ) -> Result<std::result::Result<T, E>> {
        crate::cli::check_ref_arg(treeish)?;
        let mut git_dir = std::ffi::OsString::from("--git-dir=");
        git_dir.push(&self.dir);
        let mut cmd = Command::new(&self.program);
        cmd.arg(git_dir)
            .args(["archive", "--format=tar", treeish])
            .current_dir(&self.dir)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for var in crate::cli::REPO_ENV {
            cmd.env_remove(var);
        }
        let mut child = cmd.spawn().map_err(|e| {
            GitError::new(
                ErrorKind::Command,
                format!("cannot run {}: {e}", self.program.display()),
            )
        })?;
        let mut stderr = child.stderr.take().expect("piped");
        let said = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = stderr.by_ref().take(64 * 1024).read_to_end(&mut text);
            // Keep draining so git never blocks on a full pipe.
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            text
        });
        let mut stdout = child.stdout.take().expect("piped");
        let consumed = consume(&mut stdout);
        if consumed.is_ok() {
            // The padding after the archive's end.
            let _ = std::io::copy(&mut stdout.by_ref().take(TRAILER), &mut std::io::sink());
        }
        drop(stdout);
        if consumed.is_err() {
            let _ = child.kill();
        }
        let status = child.wait().map_err(GitError::other)?;
        let said = said.join().unwrap_or_default();
        if consumed.is_err() || status.success() {
            return Ok(consumed);
        }
        let said = String::from_utf8_lossy(&said).trim().to_owned();
        Err(GitError::new(
            ErrorKind::Command,
            crate::redact(if said.is_empty() {
                "git archive failed"
            } else {
                &said
            }),
        ))
    }
}
