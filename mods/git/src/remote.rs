// SPDX-License-Identifier: Apache-2.0

//! Fetch, pull and push (ADR 0034), through the user's own `git`.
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
use std::process::Output;

use crate::cli::{check_ref_arg, failure};
use crate::{ErrorKind, GitError, Repo, Result};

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
fn network_error(remote: &str, said: String) -> GitError {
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

impl Repo {
    /// Run a network operation: `git args…` with prompts off, its output
    /// redacted.
    fn net<I, S>(&self, args: I) -> Result<RedactedOutput>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let own_ssh = ["GIT_SSH_COMMAND", "GIT_SSH"]
            .iter()
            .any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()))
            || self.config("core.sshCommand").is_some();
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
        let out = self.run_at(self.workdir(), args, None, &env)?;
        Ok(RedactedOutput::of(&out))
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

    /// `git push`, or `git push -u <default remote> <branch>` for a branch
    /// with no upstream. Never forced: a rejection is
    /// [`ErrorKind::Rejected`].
    pub fn push(&self) -> Result<Pushed> {
        let branch = self.branch_for("push")?;
        check_ref_arg(&branch)?;
        let upstream = self.upstream();
        let (remote, set_upstream, commits) = match &upstream {
            Some(up) => {
                let remote = self
                    .config(&format!("branch.{branch}.pushRemote"))
                    .or_else(|| self.config("remote.pushDefault"))
                    .or_else(|| self.config(&format!("branch.{branch}.remote")))
                    .unwrap_or_else(|| up.split('/').next().unwrap_or("origin").to_owned());
                let ahead = self.ahead_behind().map(|(a, _)| a).unwrap_or(0);
                (remote, false, ahead)
            }
            None => {
                let remote = self.default_remote()?;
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
                (remote, true, commits)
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
struct RedactedOutput {
    success: bool,
    stdout: String,
    stderr: String,
    failure: String,
}

impl RedactedOutput {
    fn of(out: &Output) -> Self {
        Self {
            success: out.status.success(),
            stdout: redact(&String::from_utf8_lossy(&out.stdout)),
            stderr: redact(&String::from_utf8_lossy(&out.stderr)),
            failure: redact(&failure(out)),
        }
    }

    /// What it said when it failed.
    fn said(&self) -> String {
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
