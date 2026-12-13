// SPDX-License-Identifier: Apache-2.0

//! Fetch, pull, push and clone (ADR 0034), through the user's own `git`.
//!
//! Network operations run the user's `git` in the work tree, so their
//! credential helpers, SSH agent, `~/.gitconfig` and hooks apply as in a
//! terminal, and Coqo never sees a credential. They never prompt:
//!
//! - `GIT_TERMINAL_PROMPT=0`, and `GIT_ASKPASS` set but empty, which turns
//!   off every askpass program (`core.askPass`, `SSH_ASKPASS`) too;
//! - `ssh -o BatchMode=yes`, but only when the user has no ssh command of
//!   their own (`GIT_SSH_COMMAND`, `GIT_SSH`, `core.sshCommand`);
//! - stdin is closed.
//!
//! What `git` prints is passed through [`redact`] before it goes anywhere,
//! so a remote URL with `user:password@` in it never reaches a message or a
//! log. Errors name remotes, never their URLs.
//!
//! **Never forced:** push adds no `--force` of any kind. A rejected push is
//! [`ErrorKind::Rejected`]: pull first.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Output;

use crate::cli::{check_ref_arg, failure, run};
use crate::{ErrorKind, Git, GitError, Repo, Result};

/// How a pull joins the upstream's commits with the branch's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PullMode {
    /// `git pull --ff-only`: only when the branch has no commits of its
    /// own; a diverged branch is [`ErrorKind::Diverged`].
    #[default]
    FfOnly,
    /// `git pull --rebase`: the branch's own commits go on top.
    Rebase,
    /// `git pull --no-rebase`: a merge commit when they diverged.
    Merge,
}

/// What a fetch did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetched {
    /// The remotes fetched from.
    pub remotes: Vec<String>,
}

/// What a pull did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pulled {
    /// The upstream, such as `origin/main`.
    pub upstream: String,
    /// Commits of the upstream the branch did not have before; `0` is
    /// "already up to date".
    pub commits: u32,
}

/// What a push did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pushed {
    /// The remote pushed to.
    pub remote: String,
    /// The branch pushed.
    pub branch: String,
    /// The branch had no upstream: it was pushed with `-u`, and now tracks
    /// `remote/branch`.
    pub set_upstream: bool,
    /// Commits the remote did not have; `0` with `up_to_date`.
    pub commits: u32,
    /// The remote already had everything.
    pub up_to_date: bool,
}

/// Where the current branch goes when it is pushed, for opening a change
/// request from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushTarget {
    /// The local branch.
    pub branch: String,
    /// The remote it is pushed to, as [`Repo::push`] picks it.
    pub remote: String,
    /// That remote's URL as configured. It may hold credentials: never
    /// show or log it unless [redacted](redact).
    pub url: String,
    /// The branch's name on the remote (`@{push}`; the local name when git
    /// can't say).
    pub remote_branch: String,
    /// The commit the remote has for it, as last fetched or pushed
    /// (`refs/remotes/<remote>/<remote_branch>`); `None` when it doesn't
    /// have the branch.
    pub pushed: Option<String>,
    /// The commit `HEAD` is at; `None` on a branch with no commits yet.
    pub head: Option<String>,
    /// The remote's default branch as last fetched
    /// (`refs/remotes/<remote>/HEAD`), without the remote's name.
    pub default_branch: Option<String>,
}

/// `text` without the userinfo of any URL in it: `https://me:secret@host/x`
/// becomes `https://host/x`.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '/' | '?' | '#' | '\'' | '"' | '<' | '>' | '`')
            })
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        out.push_str(match authority.rfind('@') {
            Some(at) => &authority[at + 1..],
            None => authority,
        });
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Whether what `git` said means it couldn't sign in.
fn is_auth_failure(said: &str) -> bool {
    let s = said.to_ascii_lowercase();
    [
        "could not read username",
        "could not read password",
        "terminal prompts disabled",
        "authentication failed",
        "permission denied (publickey",
        "permission denied (password",
        "permission denied, please try again",
        "invalid username or password",
        "http basic: access denied",
        "returned error: 401",
        "returned error: 403",
        "access denied",
    ]
    .iter()
    .any(|p| s.contains(p))
}

/// Whether what `git` said means it couldn't reach the remote at all.
fn is_unreachable(said: &str) -> bool {
    let s = said.to_ascii_lowercase();
    [
        "could not resolve host",
        "failed to connect",
        "couldn't connect",
        "connection refused",
        "connection timed out",
        "operation timed out",
        "network is unreachable",
        "no route to host",
        "could not read from remote repository",
        "does not appear to be a git repository",
    ]
    .iter()
    .any(|p| s.contains(p))
}

/// The error for a network operation on `remote` that failed saying
/// `said` (already redacted).
pub(crate) fn network_error(remote: &str, said: String) -> GitError {
    if is_auth_failure(&said) {
        return GitError::new(
            ErrorKind::Auth,
            format!(
                "Git couldn't sign in to {remote}. Set up a credential helper or SSH key, then try again."
            ),
        );
    }
    if is_unreachable(&said) {
        return GitError::new(
            ErrorKind::Command,
            format!("Git couldn't reach {remote}: {}", last_line(&said)),
        );
    }
    GitError::new(ErrorKind::Command, said)
}

/// The last non-empty line of `text` (git's `fatal:` summary), without the
/// `fatal: ` prefix.
fn last_line(text: &str) -> &str {
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(text);
    line.strip_prefix("fatal: ").unwrap_or(line)
}

/// Whether the user set an ssh command of their own in the environment
/// (`GIT_SSH_COMMAND`, `GIT_SSH`).
pub(crate) fn own_ssh_in_env() -> bool {
    ["GIT_SSH_COMMAND", "GIT_SSH"]
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()))
}

/// The environment of a network operation: no terminal prompt, no askpass
/// program, and ssh in batch mode unless the user has an ssh command of
/// their own (`own_ssh`).
pub(crate) fn prompt_free_env(own_ssh: bool) -> Vec<(&'static str, Option<&'static OsStr>)> {
    let mut env: Vec<(&str, Option<&OsStr>)> = vec![
        ("GIT_TERMINAL_PROMPT", Some(OsStr::new("0"))),
        // Set but empty: git skips GIT_ASKPASS, core.askPass and
        // SSH_ASKPASS alike, and with terminal prompts off it fails.
        ("GIT_ASKPASS", Some(OsStr::new(""))),
    ];
    if !own_ssh {
        env.push((
            "GIT_SSH_COMMAND",
            Some(OsStr::new("ssh -o BatchMode=yes -o ConnectTimeout=30")),
        ));
    }
    env
}

/// Whether a remote URL goes over ssh: `ssh://…`, `git+ssh://…`, or the
/// scp-like `user@host:path` (a `:` before any `/`, and no scheme).
pub fn is_ssh_url(url: &str) -> bool {
    let url = url.trim();
    if let Some((scheme, _)) = url.split_once("://") {
        return matches!(
            scheme.to_ascii_lowercase().as_str(),
            "ssh" | "git+ssh" | "ssh+git"
        );
    }
    match (url.find(':'), url.find('/')) {
        // `C:\…` is a Windows path, not a host.
        (Some(colon), slash) => colon > 1 && slash.is_none_or(|s| colon < s),
        (None, _) => false,
    }
}

/// Refuse a repository URL `git` must not be handed: empty, option-like
/// (`-…`), with whitespace or control characters, or a transport that runs
/// a command (`ext::`, `fd::`). The error shows it [redacted](redact).
pub fn check_remote_url(url: &str) -> Result<()> {
    let lower = url.trim().to_ascii_lowercase();
    if url.trim().is_empty()
        || url.starts_with('-')
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
        // Transports that run commands.
        || lower.starts_with("ext::")
        || lower.starts_with("fd::")
    {
        return Err(GitError::new(
            ErrorKind::Invalid,
            format!("not a repository URL: {}", redact(url)),
        ));
    }
    Ok(())
}

/// What a clone made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cloned {
    /// The new work tree's top folder (canonical).
    pub path: PathBuf,
}

impl Git {
    /// `git clone -- <url> <dest>` with the user's own `git`, never
    /// prompting (ADR 0034). `dest` is absolute, its parent exists, and it
    /// does not exist yet (or is an empty folder). What `git` prints is
    /// [redacted](redact), and errors name the repository as `name`
    /// (`owner/repo`), never by its URL.
    pub fn clone_repo(&self, url: &str, dest: &Path, name: &str) -> Result<Cloned> {
        let invalid = |m: String| GitError::new(ErrorKind::Invalid, m);
        check_remote_url(url)?;
        if !dest.is_absolute() {
            return Err(invalid(format!("{} is not absolute", dest.display())));
        }
        let parent = dest.parent().filter(|p| p.is_dir()).ok_or_else(|| {
            GitError::new(
                ErrorKind::NotFound,
                format!("{}: no such folder", dest.display()),
            )
        })?;
        if dest.exists()
            && std::fs::read_dir(dest).map_or(true, |mut entries| entries.next().is_some())
        {
            return Err(invalid(format!(
                "{} already exists. Choose another folder.",
                dest.display()
            )));
        }
        let own_ssh = own_ssh_in_env() || {
            let out = run(
                &self.options.program,
                parent,
                ["config", "--get", "core.sshCommand"],
                None,
                &[],
            )?;
            !out.stdout.trim_ascii().is_empty()
        };
        let args: [&OsStr; 5] = [
            OsStr::new("clone"),
            OsStr::new("--quiet"),
            OsStr::new("--"),
            OsStr::new(url),
            dest.as_os_str(),
        ];
        let out = run(
            &self.options.program,
            parent,
            args,
            None,
            &prompt_free_env(own_ssh),
        )?;
        let out = RedactedOutput::of(&out);
        if !out.success {
            return Err(network_error(name, out.said()));
        }
        let path = dest.canonicalize().map_err(GitError::other)?;
        Ok(Cloned { path })
    }
}

impl Repo {
    /// Run a network operation: `git args…` with prompts off, its output
    /// redacted.
    fn net<I, S>(&self, args: I) -> Result<RedactedOutput>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let own_ssh = own_ssh_in_env() || self.config("core.sshCommand").is_some();
        let out = self.run_at(self.workdir(), args, None, &prompt_free_env(own_ssh))?;
        Ok(RedactedOutput::of(&out))
    }

    /// The fetch URLs of the repository's remotes (`remote.<name>.url`), as
    /// configured. They may hold userinfo: never log or show them unless
    /// [redacted](redact).
    pub fn remote_urls(&self) -> Result<Vec<String>> {
        let out = self.run_at(
            self.workdir(),
            ["config", "--get-regexp", r"^remote\..*\.url$"],
            None,
            &[],
        )?;
        // Exit status 1: no remote at all.
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split_once(' ').map(|(_, url)| url.trim().to_owned()))
            .filter(|url| !url.is_empty())
            .collect())
    }

    /// `git config --get key`, or `None` when it's not set.
    pub(crate) fn config(&self, key: &str) -> Option<String> {
        let out = self.git(["config", "--get", key], None).ok()?;
        let value = String::from_utf8_lossy(&out).trim().to_owned();
        (!value.is_empty()).then_some(value)
    }

    /// The repository's remotes, in `git remote` order.
    pub fn remotes(&self) -> Result<Vec<String>> {
        let out = self.git(["remote"], None)?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToOwned::to_owned)
            .collect())
    }

    /// The branch `HEAD` is on, read fresh from `git`; `None` when detached.
    fn current_branch(&self) -> Result<Option<String>> {
        let out = self.git(["branch", "--show-current"], None)?;
        let name = String::from_utf8_lossy(&out).trim().to_owned();
        Ok((!name.is_empty()).then_some(name))
    }

    /// The branch, or an error saying a detached `HEAD` can't `what`.
    fn branch_for(&self, what: &str) -> Result<String> {
        self.current_branch()?.ok_or_else(|| {
            GitError::new(
                ErrorKind::Command,
                format!("HEAD is detached: switch to a branch to {what}"),
            )
        })
    }

    /// The current branch's upstream (`origin/main`), if it has one.
    fn upstream(&self) -> Option<String> {
        let out = self
            .git(
                [
                    "rev-parse",
                    "--abbrev-ref",
                    "--symbolic-full-name",
                    "@{upstream}",
                ],
                None,
            )
            .ok()?;
        let name = String::from_utf8_lossy(&out).trim().to_owned();
        (!name.is_empty()).then_some(name)
    }

    /// Commits `HEAD` has that the upstream lacks, and the reverse.
    fn ahead_behind(&self) -> Result<(u32, u32)> {
        let out = self.git(
            ["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
            None,
        )?;
        let text = String::from_utf8_lossy(&out);
        let mut parts = text.split_whitespace().map(|n| n.parse().unwrap_or(0));
        Ok((parts.next().unwrap_or(0), parts.next().unwrap_or(0)))
    }

    /// Where a branch without an upstream is pushed: `remote.pushDefault`,
    /// else `origin`, else the only remote.
    fn default_remote(&self) -> Result<String> {
        let remotes = self.remotes()?;
        if let Some(r) = self.config("remote.pushDefault")
            && remotes.contains(&r)
        {
            return Ok(r);
        }
        if remotes.iter().any(|r| r == "origin") {
            return Ok("origin".into());
        }
        match remotes.as_slice() {
            [only] => Ok(only.clone()),
            [] => Err(GitError::new(
                ErrorKind::Command,
                "This repository has no remote to push to",
            )),
            _ => Err(GitError::new(
                ErrorKind::Command,
                "This repository has several remotes and none is the default: set remote.pushDefault",
            )),
        }
    }

    /// The remote the current branch fetches from: its `branch.<name>.remote`,
    /// else the default one.
    fn branch_remote(&self) -> Result<String> {
        if let Some(branch) = self.current_branch()?
            && let Some(remote) = self.config(&format!("branch.{branch}.remote"))
            && remote != "."
        {
            return Ok(remote);
        }
        self.default_remote().map_err(|_| {
            GitError::new(
                ErrorKind::Command,
                "This repository has no remote to fetch from",
            )
        })
    }

    /// Every remote's name and fetch URL as configured (before any
    /// `insteadOf` rewrite), in `git config` order. The URLs may hold
    /// credentials: [`redact`] them before showing one.
    pub fn remotes_with_urls(&self) -> Result<Vec<(String, String)>> {
        // Exit 1 is "no match": no remotes.
        let Ok(out) = self.git(["config", "--get-regexp", r"^remote\..+\.url$"], None) else {
            return Ok(Vec::new());
        };
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|line| {
                let (key, url) = line.split_once(' ')?;
                let name = key.strip_prefix("remote.")?.strip_suffix(".url")?;
                Some((name.to_owned(), url.trim().to_owned()))
            })
            .collect())
    }

    /// Fetch `src` from `remote` into the ref `dst` (forced, no tags) and
    /// return the commit it names, through the user's `git` (ADR 0034). It
    /// writes only `dst`: no branch and no work tree changes. Meant for a
    /// ref outside `refs/heads` such as a change request's head.
    pub fn fetch_ref(&self, remote: &str, src: &str, dst: &str) -> Result<String> {
        check_ref_arg(remote)?;
        check_ref_arg(src)?;
        check_ref_arg(dst)?;
        let spec = format!("+{src}:{dst}");
        let out = self.net([
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--",
            remote,
            spec.as_str(),
        ])?;
        if !out.success {
            return Err(network_error(remote, out.said()));
        }
        let commit = format!("{dst}^{{commit}}");
        let out = self.git(["rev-parse", "--verify", "-q", commit.as_str()], None)?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// The commit `HEAD` is at; `None` on a branch with no commits yet.
    pub fn head_commit(&self) -> Result<Option<String>> {
        Ok(self.head()?.oid)
    }

    /// Whether `rev` is a commit this repository has that `HEAD` already
    /// contains (`rev` is `HEAD` or an ancestor of it). `false` for a
    /// commit it lacks or one `HEAD` doesn't contain.
    pub fn head_contains(&self, rev: &str) -> Result<bool> {
        check_ref_arg(rev)?;
        let out = self.run_at(
            self.workdir(),
            ["merge-base", "--is-ancestor", rev, "HEAD"],
            None,
            &[],
        )?;
        Ok(out.status.success())
    }

    /// Move the current branch (or a detached `HEAD`) forward to `rev`
    /// with `git merge --ff-only`. Fails, changing nothing, when `rev` is
    /// not a descendant of `HEAD` ([`ErrorKind::Diverged`]) or when a
    /// change in the way would be overwritten.
    pub fn fast_forward_to(&self, rev: &str) -> Result<()> {
        check_ref_arg(rev)?;
        let out = self.run_at(
            self.workdir(),
            ["merge", "--ff-only", "--quiet", rev],
            None,
            &[],
        )?;
        if out.status.success() {
            return Ok(());
        }
        let said = failure(&out);
        if said
            .to_ascii_lowercase()
            .contains("not possible to fast-forward")
            || said.to_ascii_lowercase().contains("diverging")
        {
            return Err(GitError::new(
                ErrorKind::Diverged,
                "The branch has commits of its own, so it can't be fast-forwarded",
            ));
        }
        Err(GitError::new(ErrorKind::Command, said))
    }

    /// Move the current branch to `rev` whatever `HEAD` was
    /// (`git reset --keep`): the branch gives up its old commits, which stay
    /// in the reflog. Uncommitted changes stay; if one is in the way the
    /// reset fails and changes nothing. For a branch Coqo owns, after the
    /// remote's history was rewritten.
    pub fn reset_keep_to(&self, rev: &str) -> Result<()> {
        check_ref_arg(rev)?;
        let out = self.run_at(
            self.workdir(),
            ["reset", "--keep", "--quiet", rev],
            None,
            &[],
        )?;
        if out.status.success() {
            return Ok(());
        }
        Err(GitError::new(ErrorKind::Command, failure(&out)))
    }

    /// `git fetch --prune` from the current branch's remote, or from every
    /// remote (`--all`).
    pub fn fetch(&self, all: bool) -> Result<Fetched> {
        let remotes = if all {
            let remotes = self.remotes()?;
            if remotes.is_empty() {
                return Err(GitError::new(
                    ErrorKind::Command,
                    "This repository has no remote to fetch from",
                ));
            }
            remotes
        } else {
            vec![self.branch_remote()?]
        };
        let mut args = vec!["fetch", "--prune", "--quiet"];
        if all {
            args.push("--all");
        } else {
            args.push("--");
            args.push(remotes[0].as_str());
        }
        let out = self.net(&args)?;
        if !out.success {
            let label = if all { "a remote" } else { remotes[0].as_str() };
            return Err(network_error(label, out.said()));
        }
        Ok(Fetched { remotes })
    }

    /// Why a pull can't start: a merge, rebase, cherry-pick or revert in
    /// progress, or unmerged paths.
    fn check_pull(&self) -> Result<()> {
        let dir = self.git_dir();
        let busy = [
            ("MERGE_HEAD", "a merge"),
            ("rebase-merge", "a rebase"),
            ("rebase-apply", "a rebase"),
            ("CHERRY_PICK_HEAD", "a cherry-pick"),
            ("REVERT_HEAD", "a revert"),
        ]
        .into_iter()
        .find(|(f, _)| dir.join(f).exists());
        if let Some((_, what)) = busy {
            return Err(GitError::new(
                ErrorKind::InProgress,
                format!(
                    "Finish {what} first: it is still in progress. Resolve it and commit, or abort it."
                ),
            ));
        }
        let out = self.git(["diff", "--name-only", "--diff-filter=U"], None)?;
        if !out.trim_ascii().is_empty() {
            return Err(GitError::new(
                ErrorKind::InProgress,
                "Resolve the conflicts first: some files are still unmerged.",
            ));
        }
        Ok(())
    }

    /// `git pull` with `mode` (fast-forward only by default). Refused while
    /// a merge or rebase is in progress; a dirty tree is up to git.
    pub fn pull(&self, mode: PullMode) -> Result<Pulled> {
        self.check_pull()?;
        let branch = self.branch_for("pull")?;
        // A configured upstream that was never fetched has no ref yet; the
        // pull's own fetch makes it.
        let configured = || {
            let remote = self.config(&format!("branch.{branch}.remote"))?;
            let merge = self.config(&format!("branch.{branch}.merge"))?;
            let name = merge.strip_prefix("refs/heads/").unwrap_or(&merge);
            Some(format!("{remote}/{name}"))
        };
        let Some(upstream) = self.upstream().or_else(configured) else {
            return Err(GitError::new(
                ErrorKind::Command,
                format!("{branch} has no upstream branch to pull from. Push it to set one up."),
            ));
        };
        let remote = self
            .config(&format!("branch.{branch}.remote"))
            .unwrap_or_else(|| upstream.split('/').next().unwrap_or("origin").to_owned());
        let before = self
            .git(["rev-parse", "--verify", "-q", "HEAD"], None)
            .ok()
            .map(|o| String::from_utf8_lossy(&o).trim().to_owned());
        let flags: &[&str] = match mode {
            PullMode::FfOnly => &["--no-rebase", "--ff-only"],
            PullMode::Rebase => &["--rebase"],
            PullMode::Merge => &["--no-rebase", "--ff", "--no-edit"],
        };
        let mut args = vec!["pull", "--quiet"];
        args.extend_from_slice(flags);
        let out = self.net(&args)?;
        if !out.success {
            let said = out.said();
            let lower = said.to_ascii_lowercase();
            if mode == PullMode::FfOnly
                && (lower.contains("not possible to fast-forward") || lower.contains("diverg"))
                && let Ok((ahead, behind)) = self.ahead_behind()
                && ahead > 0
                && behind > 0
            {
                return Err(GitError::new(
                    ErrorKind::Diverged,
                    format!("{branch} has diverged from {upstream} (↑{ahead} ↓{behind})"),
                ));
            }
            return Err(network_error(&remote, said));
        }
        let range = match &before {
            Some(b) => format!("{b}..@{{upstream}}"),
            None => "@{upstream}".into(),
        };
        let commits = self
            .git(["rev-list", "--count", range.as_str()], None)
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o).trim().parse().ok())
            .unwrap_or(0);
        Ok(Pulled { upstream, commits })
    }

    /// Bring `base` up to date from its upstream before a new worktree's
    /// branch starts from it (#1305). Returns the start point to use instead
    /// of `base`, or `None` to use `base` as it is.
    ///
    /// - A local branch with an upstream: its remote is fetched. When the
    ///   upstream has moved on and the branch has no commits of its own, the
    ///   branch is fast-forwarded (`update-ref` with its old value, so
    ///   nothing that moved meanwhile is lost) unless a worktree has it
    ///   checked out; then that work tree is left alone and the upstream's
    ///   commit is returned. A branch ahead of its upstream already has
    ///   everything and is used as it is. One that diverged is
    ///   [`ErrorKind::Diverged`]: nothing is moved or forced.
    /// - A remote-tracking branch (`origin/main`): its remote is fetched.
    /// - Anything else (no upstream, a tag, a commit): nothing to update.
    ///
    /// A failed fetch is an error: the caller doesn't start from a base it
    /// meant to update and couldn't.
    pub fn update_base(&self, base: &str) -> Result<Option<String>> {
        check_ref_arg(base)?;
        let local = format!("refs/heads/{base}");
        let Some(old) = self.commit_at(&local) else {
            let tracking = format!("refs/remotes/{base}");
            if self.commit_at(&tracking).is_some()
                && let Some(remote) = self
                    .remotes()?
                    .into_iter()
                    .filter(|r| base.starts_with(&format!("{r}/")))
                    .max_by_key(String::len)
            {
                self.fetch_remote(&remote)?;
            }
            return Ok(None);
        };
        let Some(remote) = self
            .config(&format!("branch.{base}.remote"))
            .filter(|r| r != ".")
        else {
            return Ok(None);
        };
        if self.config(&format!("branch.{base}.merge")).is_none() {
            return Ok(None);
        }
        self.fetch_remote(&remote)?;
        let upstream_spec = format!("{base}@{{upstream}}");
        let Some(new) = self.commit_at(&upstream_spec) else {
            return Err(GitError::new(
                ErrorKind::Command,
                format!("{base}'s upstream isn't on {remote} after fetching it"),
            ));
        };
        let contains = |ancestor: &str, of: &str| -> Result<bool> {
            let out = self.run_at(
                self.workdir(),
                ["merge-base", "--is-ancestor", ancestor, of],
                None,
                &[],
            )?;
            Ok(out.status.success())
        };
        if new == old || contains(&new, &old)? {
            return Ok(None);
        }
        if !contains(&old, &new)? {
            let upstream = self
                .git(["rev-parse", "--abbrev-ref", upstream_spec.as_str()], None)
                .map(|o| String::from_utf8_lossy(&o).trim().to_owned())
                .unwrap_or_else(|_| format!("{remote}/{base}"));
            return Err(GitError::new(
                ErrorKind::Diverged,
                format!(
                    "{base} has diverged from {upstream}, so it can't be updated: \
                     pull it first, or create the worktree from {base} as it is"
                ),
            ));
        }
        let checked_out = self
            .worktrees()?
            .iter()
            .any(|w| w.branch.as_deref() == Some(base));
        if checked_out {
            return Ok(Some(new));
        }
        let message = format!("coqo: fast-forward {base} before a new worktree");
        self.git(
            [
                "update-ref",
                "-m",
                message.as_str(),
                local.as_str(),
                new.as_str(),
                old.as_str(),
            ],
            None,
        )?;
        Ok(None)
    }

    /// `git fetch --quiet <remote>`.
    fn fetch_remote(&self, remote: &str) -> Result<()> {
        check_ref_arg(remote)?;
        let out = self.net(["fetch", "--quiet", "--", remote])?;
        if !out.success {
            return Err(network_error(remote, out.said()));
        }
        Ok(())
    }

    /// The remote [`push`](Self::push) sends `branch` to: with an upstream,
    /// `branch.<name>.pushRemote`, `remote.pushDefault`, `branch.<name>.remote`
    /// or the upstream's remote; without one, the default remote.
    fn push_remote(&self, branch: &str, upstream: Option<&str>) -> Result<String> {
        match upstream {
            Some(up) => Ok(self
                .config(&format!("branch.{branch}.pushRemote"))
                .or_else(|| self.config("remote.pushDefault"))
                .or_else(|| self.config(&format!("branch.{branch}.remote")))
                .unwrap_or_else(|| up.split('/').next().unwrap_or("origin").to_owned())),
            None => self.default_remote(),
        }
    }

    /// The commit `rev` names, or `None` when it names none (or isn't a
    /// valid revision).
    pub fn commit_of(&self, rev: &str) -> Option<String> {
        check_ref_arg(rev).ok()?;
        self.commit_at(rev)
    }

    /// The commit `rev` names, or `None` when it names none.
    fn commit_at(&self, rev: &str) -> Option<String> {
        let commit = format!("{rev}^{{commit}}");
        let out = self
            .git(["rev-parse", "--verify", "-q", commit.as_str()], None)
            .ok()?;
        let oid = String::from_utf8_lossy(&out).trim().to_owned();
        (!oid.is_empty()).then_some(oid)
    }

    /// Where the current branch goes when pushed ([`PushTarget`]), from
    /// what the repository knows locally: nothing is fetched.
    pub fn push_target(&self) -> Result<PushTarget> {
        let branch = self.branch_for("open a pull request")?;
        check_ref_arg(&branch)?;
        let upstream = self.upstream();
        let remote = self.push_remote(&branch, upstream.as_deref())?;
        let url = self
            .remotes_with_urls()?
            .into_iter()
            .find(|(name, _)| *name == remote)
            .map(|(_, url)| url)
            .ok_or_else(|| {
                GitError::new(
                    ErrorKind::Command,
                    format!("The remote {remote} has no URL"),
                )
            })?;
        let prefix = format!("{remote}/");
        let remote_branch = self
            .git(
                [
                    "rev-parse",
                    "--abbrev-ref",
                    "--symbolic-full-name",
                    "@{push}",
                ],
                None,
            )
            .ok()
            .map(|o| String::from_utf8_lossy(&o).trim().to_owned())
            .and_then(|p| p.strip_prefix(&prefix).map(str::to_owned))
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| branch.clone());
        let pushed = self.commit_at(&format!("refs/remotes/{remote}/{remote_branch}"));
        let default_branch = self
            .git(
                [
                    "symbolic-ref",
                    "-q",
                    "--short",
                    &format!("refs/remotes/{remote}/HEAD"),
                ],
                None,
            )
            .ok()
            .map(|o| String::from_utf8_lossy(&o).trim().to_owned())
            .and_then(|d| d.strip_prefix(&prefix).map(str::to_owned))
            .filter(|d| !d.is_empty());
        Ok(PushTarget {
            branch,
            remote,
            url,
            remote_branch,
            pushed,
            head: self.commit_at("HEAD"),
            default_branch,
        })
    }

    /// The best common ancestor of `a` and `b` (`git merge-base`); `None`
    /// when they have none or either names no commit.
    pub fn merge_base(&self, a: &str, b: &str) -> Result<Option<String>> {
        check_ref_arg(a)?;
        check_ref_arg(b)?;
        // Exit 1: no common ancestor.
        let Ok(out) = self.git(["merge-base", a, b], None) else {
            return Ok(None);
        };
        let oid = String::from_utf8_lossy(&out).trim().to_owned();
        Ok((!oid.is_empty()).then_some(oid))
    }

    /// How many commits `head` has that `base` lacks (`git rev-list
    /// --count base..head`).
    pub fn count_commits(&self, base: &str, head: &str) -> Result<u32> {
        check_ref_arg(base)?;
        check_ref_arg(head)?;
        let range = format!("{base}..{head}");
        let out = self.git(["rev-list", "--count", range.as_str()], None)?;
        String::from_utf8_lossy(&out)
            .trim()
            .parse()
            .map_err(|_| GitError::new(ErrorKind::Command, "git rev-list gave no count"))
    }

    /// `git push`, or `git push -u <default remote> <branch>` for a branch
    /// with no upstream. Never forced: a rejection is
    /// [`ErrorKind::Rejected`].
    pub fn push(&self) -> Result<Pushed> {
        let branch = self.branch_for("push")?;
        check_ref_arg(&branch)?;
        let upstream = self.upstream();
        let remote = self.push_remote(&branch, upstream.as_deref())?;
        let (set_upstream, commits) = match &upstream {
            Some(_) => {
                let ahead = self.ahead_behind().map(|(a, _)| a).unwrap_or(0);
                (false, ahead)
            }
            None => {
                let commits = self
                    .git(
                        [
                            "rev-list",
                            "--count",
                            "HEAD",
                            "--not",
                            &format!("--remotes={remote}"),
                        ],
                        None,
                    )
                    .ok()
                    .and_then(|o| String::from_utf8_lossy(&o).trim().parse().ok())
                    .unwrap_or(0);
                (true, commits)
            }
        };
        let out = if set_upstream {
            self.net([
                "push",
                "--porcelain",
                "-u",
                "--",
                remote.as_str(),
                branch.as_str(),
            ])?
        } else {
            self.net(["push", "--porcelain"])?
        };
        let report = format!("{}\n{}", out.stdout, out.stderr);
        if !out.success {
            if report.contains("[rejected]")
                && (report.contains("non-fast-forward") || report.contains("fetch first"))
            {
                return Err(GitError::new(
                    ErrorKind::Rejected,
                    format!("{remote} has commits you don't have; pull first"),
                ));
            }
            return Err(network_error(&remote, out.said()));
        }
        // `--porcelain`: `=` is a ref that was already up to date.
        let ours = format!("\trefs/heads/{branch}:");
        let lines: Vec<&str> = report.lines().filter(|l| l.contains(&ours)).collect();
        let up_to_date = report.contains("Everything up-to-date")
            || (!lines.is_empty() && lines.iter().all(|l| l.starts_with('=')));
        Ok(Pushed {
            remote,
            branch,
            set_upstream,
            commits: if up_to_date { 0 } else { commits },
            up_to_date,
        })
    }
}

/// A network operation's output, already [redacted](redact).
pub(crate) struct RedactedOutput {
    pub(crate) success: bool,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    failure: String,
}

impl RedactedOutput {
    pub(crate) fn of(out: &Output) -> Self {
        Self {
            success: out.status.success(),
            stdout: redact(&String::from_utf8_lossy(&out.stdout)),
            stderr: redact(&String::from_utf8_lossy(&out.stderr)),
            failure: redact(&failure(out)),
        }
    }

    /// What it said when it failed.
    pub(crate) fn said(&self) -> String {
        self.failure.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::{is_auth_failure, is_unreachable, last_line, redact};

    #[test]
    fn userinfo_is_redacted_from_urls() {
        assert_eq!(
            redact("fatal: unable to access 'https://me:s3cret@github.com/o/r.git/': 403"),
            "fatal: unable to access 'https://github.com/o/r.git/': 403"
        );
        assert_eq!(
            redact("http://token@127.0.0.1:9/x and ssh://git@host:22/y"),
            "http://127.0.0.1:9/x and ssh://host:22/y"
        );
        assert_eq!(redact("https://a:b@host"), "https://host");
        assert_eq!(redact("https://a:b@host?q=1"), "https://host?q=1");
        // Nothing to hide: unchanged.
        let plain = "To /tmp/remote.git\n   1234..5678  main -> main\nuser@example.com";
        assert_eq!(redact(plain), plain);
        assert_eq!(redact("https://github.com/o/r"), "https://github.com/o/r");
    }

    #[test]
    fn failures_are_classified() {
        assert!(is_auth_failure(
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled"
        ));
        assert!(is_auth_failure(
            "git@github.com: Permission denied (publickey).\n\
             fatal: Could not read from remote repository."
        ));
        assert!(is_auth_failure(
            "fatal: Authentication failed for 'https://x/'"
        ));
        assert!(!is_auth_failure("fatal: couldn't find remote ref nope"));
        assert!(is_unreachable(
            "fatal: unable to access 'http://127.0.0.1:1/r/': Failed to connect to 127.0.0.1 port 1"
        ));
        assert!(is_unreachable(
            "ssh: Could not resolve hostname nope: Name or service not known\n\
             fatal: Could not read from remote repository."
        ));
        assert_eq!(last_line("hint: a\nfatal: the end\n"), "the end");
    }
}

#[cfg(test)]
mod clone_tests {
    use std::path::{Path, PathBuf};

    use crate::testing::{Fixture, bare};
    use crate::{ErrorKind, Git};

    use super::is_ssh_url;

    #[test]
    fn ssh_urls_are_told_from_https_and_paths() {
        assert!(is_ssh_url("git@github.com:acme/web.git"));
        assert!(is_ssh_url("ssh://git@ghe.example.com:2222/acme/web.git"));
        assert!(is_ssh_url("git+ssh://host/acme/web"));
        assert!(!is_ssh_url("https://github.com/acme/web.git"));
        assert!(!is_ssh_url("http://user:pw@host/acme/web"));
        assert!(!is_ssh_url("/home/me/web.git"));
        assert!(!is_ssh_url("file:///home/me/web.git"));
        assert!(!is_ssh_url(r"C:\code\web"));
    }

    /// A bare repository with one commit on `main`.
    fn remote(tmp: &Path) -> PathBuf {
        let bare = bare(&tmp.join("web.git"));
        let them = Fixture::init(&tmp.join("them"));
        them.write("README.md", "# web\n");
        them.commit_all("initial");
        them.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
        them.git(&["push", "-q", "-u", "origin", "main"]);
        bare
    }

    #[test]
    fn clones_into_a_new_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = remote(tmp.path());
        let dest = tmp.path().join("code").join("web");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let cloned = Git::default()
            .clone_repo(bare.to_str().unwrap(), &dest, "acme/web")
            .unwrap();
        assert_eq!(cloned.path, dest.canonicalize().unwrap());
        assert_eq!(
            std::fs::read_to_string(dest.join("README.md")).unwrap(),
            "# web\n"
        );
    }

    #[test]
    fn refuses_what_it_should_not_clone() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = remote(tmp.path());
        let git = Git::default();
        let url = bare.to_str().unwrap();
        // An existing folder with files in it.
        let taken = tmp.path().join("them");
        let err = git.clone_repo(url, &taken, "acme/web").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Invalid, "{err:?}");
        // A relative destination.
        assert_eq!(
            git.clone_repo(url, Path::new("web"), "acme/web")
                .unwrap_err()
                .kind,
            ErrorKind::Invalid
        );
        // An option, a transport that runs commands, nothing.
        let dest = tmp.path().join("new");
        for url in ["--upload-pack=touch x", "ext::sh", ""] {
            assert_eq!(
                git.clone_repo(url, &dest, "acme/web").unwrap_err().kind,
                ErrorKind::Invalid,
                "{url}"
            );
        }
        assert!(!dest.exists());
        // A missing parent folder.
        let orphan = tmp.path().join("no").join("such").join("web");
        assert_eq!(
            git.clone_repo(url, &orphan, "acme/web").unwrap_err().kind,
            ErrorKind::NotFound
        );
    }

    #[test]
    fn a_failed_clone_names_the_repository_not_the_url() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("web");
        let missing = tmp.path().join("nothing-here.git");
        let url = format!("https://me:s3cret@127.0.0.1:1{}", missing.display());
        let err = Git::default()
            .clone_repo(&url, &dest, "acme/web")
            .unwrap_err();
        assert!(!err.message.contains("s3cret"), "{}", err.message);
        assert!(err.message.contains("acme/web"), "{}", err.message);
    }
}

#[cfg(test)]
mod push_target_tests {
    use crate::testing::{Fixture, bare};
    use crate::{ErrorKind, Git, LogOptions};

    #[test]
    fn a_branch_s_push_target_merge_base_and_commits() {
        let tmp = tempfile::tempdir().unwrap();
        let remote = bare(&tmp.path().join("web.git"));
        let them = Fixture::init(&tmp.path().join("them"));
        them.write("README.md", "# web\n");
        let initial = them.commit_all("initial");
        them.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        them.git(&["push", "-q", "-u", "origin", "main"]);

        let f = Fixture::clone_of(&remote, &tmp.path().join("me"));
        // What `git clone` sets: the remote's default branch.
        f.git(&["remote", "set-head", "origin", "main"]);
        f.git(&["checkout", "-q", "-b", "loyalty"]);
        f.write("a.txt", "a\n");
        f.commit_all("feat: a");
        f.write("b.txt", "b\n");
        let head = f.commit_all("feat: b");
        let repo = Git::default().open(f.path()).unwrap();

        // Not pushed yet: no upstream, so the default remote.
        let target = repo.push_target().unwrap();
        assert_eq!(
            (
                target.branch.as_str(),
                target.remote.as_str(),
                target.url.as_str(),
                target.remote_branch.as_str()
            ),
            ("loyalty", "origin", remote.to_str().unwrap(), "loyalty")
        );
        assert_eq!(target.pushed, None);
        assert_eq!(target.head.as_deref(), Some(head.as_str()));
        assert_eq!(target.default_branch.as_deref(), Some("main"));

        assert_eq!(
            repo.merge_base("origin/main", "HEAD").unwrap().as_deref(),
            Some(initial.as_str())
        );
        assert_eq!(repo.count_commits("origin/main", "HEAD").unwrap(), 2);

        // `base..HEAD` through the log.
        let page = repo
            .log(&LogOptions {
                hide: vec!["origin/main".into()],
                ..LogOptions::default()
            })
            .unwrap();
        let subjects: Vec<_> = page.commits.iter().map(|c| c.summary.as_str()).collect();
        assert_eq!(subjects, ["feat: b", "feat: a"]);
        assert_eq!(
            repo.log(&LogOptions {
                hide: vec!["no-such-rev".into()],
                ..LogOptions::default()
            })
            .unwrap_err()
            .kind,
            ErrorKind::NotFound
        );

        // Pushed under another name: `@{push}` says where.
        f.git(&["push", "-q", "-u", "origin", "loyalty:feature/loyalty"]);
        f.git(&["config", "push.default", "upstream"]);
        let target = repo.push_target().unwrap();
        assert_eq!(target.remote_branch, "feature/loyalty");
        assert_eq!(target.pushed.as_deref(), Some(head.as_str()));

        // A commit since: the remote is behind.
        f.write("c.txt", "c\n");
        let newer = f.commit_all("feat: c");
        let target = repo.push_target().unwrap();
        assert_eq!(target.pushed.as_deref(), Some(head.as_str()));
        assert_eq!(target.head.as_deref(), Some(newer.as_str()));

        // Unrelated histories have no merge base.
        f.git(&["checkout", "-q", "--orphan", "other"]);
        f.write("z.txt", "z\n");
        f.commit_all("other");
        assert_eq!(repo.merge_base("origin/main", "HEAD").unwrap(), None);

        // A detached HEAD has no branch to open a change request from.
        f.git(&["checkout", "-q", "--detach", "main"]);
        assert!(
            repo.push_target()
                .unwrap_err()
                .message
                .contains("HEAD is detached")
        );
    }

    #[test]
    fn no_remote_is_said() {
        let tmp = tempfile::tempdir().unwrap();
        let f = Fixture::init(tmp.path());
        f.write("a.txt", "a\n");
        f.commit_all("initial");
        let repo = Git::default().open(f.path()).unwrap();
        assert!(
            repo.push_target()
                .unwrap_err()
                .message
                .contains("no remote")
        );
    }
}
