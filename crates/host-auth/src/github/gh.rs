// SPDX-License-Identifier: Apache-2.0

//! The user's own GitHub CLI: `gh auth token --hostname <host>`.
//!
//! Coqo runs the user's `gh` as a subprocess and reads what it prints. It
//! never reads gh's files (`~/.config/gh`), never changes gh's login, and
//! never prompts: stdin is closed, `GH_PROMPT_DISABLED` is set, and the
//! call has a short deadline. What gh prints on stdout is the token, so it
//! is never logged; nor is its stderr, only the exit status.

use std::ffi::OsString;
use std::io;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::Secret;

/// How long `gh auth token` may take.
pub const GH_TIMEOUT: Duration = Duration::from_secs(5);

/// What gh says about a host.
#[derive(Debug)]
pub enum GhToken {
    /// Logged in: its token.
    Token(Secret),
    /// gh is installed but not logged in to the host.
    LoggedOut,
    /// gh is not installed (not on `PATH`).
    Missing,
    /// gh ran and failed otherwise, or took too long.
    Failed(String),
}

/// How to run gh.
#[derive(Clone, Debug)]
pub struct Gh {
    program: OsString,
    path: Option<OsString>,
    env: Vec<(OsString, OsString)>,
    timeout: Duration,
}

impl Default for Gh {
    fn default() -> Self {
        Self {
            program: "gh".into(),
            path: None,
            env: Vec::new(),
            timeout: GH_TIMEOUT,
        }
    }
}

impl Gh {
    /// `gh` from `PATH`, with [`GH_TIMEOUT`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Run `program` instead (a fake gh, in tests).
    pub fn with_program(mut self, program: impl Into<OsString>) -> Self {
        self.program = program.into();
        self
    }

    /// Look the program up in `path` instead of this process's `PATH`
    /// (tests: a folder with a fake gh, or an empty one for "not
    /// installed").
    pub fn with_path(mut self, path: impl Into<OsString>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Set `key` in gh's environment (a fake gh's settings, in tests).
    pub fn with_env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Give up after `timeout`.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// `gh auth token --hostname <host>`.
    pub async fn token(&self, host: &str) -> GhToken {
        let mut command = Command::new(&self.program);
        command
            .args(["auth", "token", "--hostname", host])
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (key, value) in &self.env {
            command.env(key, value);
        }
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        let child = match command.spawn() {
            Ok(child) => child,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return GhToken::Missing,
            Err(e) => return GhToken::Failed(format!("couldn't run gh: {e}")),
        };
        let output = match tokio::time::timeout(self.timeout, child.wait_with_output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(e)) => return GhToken::Failed(format!("gh failed: {e}")),
            Err(_) => {
                return GhToken::Failed(format!(
                    "gh auth token took longer than {}s",
                    self.timeout.as_secs()
                ));
            }
        };
        if output.status.success() {
            let token = String::from_utf8(output.stdout)
                .map(|s| s.trim().to_owned())
                .unwrap_or_default();
            if token.is_empty() {
                return GhToken::LoggedOut;
            }
            return GhToken::Token(Secret::new(token));
        }
        // Neither stream is logged: nothing gh prints is worth the risk.
        tracing::debug!(host, status = %output.status, "gh has no token for the host");
        GhToken::LoggedOut
    }
}
