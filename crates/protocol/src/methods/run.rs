// SPDX-License-Identifier: Apache-2.0

//! `run/*`: run configurations and their runs (ADR 0066, #1315).
//!
//! A **run configuration** says how a service of the project runs: a name,
//! a command, a directory in the worktree, env vars, an optional pre-run
//! step and an optional port. A configuration is the **project's**: every
//! worktree of the repository lists the same ones. They are saved in
//! `coqod`'s database by default (`run/save`), or, when the user chooses,
//! in the repository's `.coqo/run.toml` to commit and share them; `run/move`
//! moves one between the two.
//!
//! A **run** is one configuration running in one workspace (a worktree),
//! keyed by (workspace, configuration name), in a daemon terminal: it
//! survives the UI, and the same configuration runs in two worktrees at
//! once, each with its own port. A client shows a run's output by attaching
//! to [`RunInfo::terminal`] with `terminal/snapshot` and `terminal/output`.
//!
//! - [`Configs`] (`run/configs`): a workspace's configurations, their
//!   file's problems, and whether the file needs the user's trust.
//! - [`Save`], [`Move`], [`Delete`]: add, change, move and remove one.
//! - [`Start`], [`Stop`], [`Restart`], [`Clear`]: one run.
//! - [`Trust`] (`run/trust`): trust the shared file's content.
//! - [`Detect`] (`run/detect`): configurations Coqo suggests from the
//!   worktree's build files, to save with [`Save`] once the user accepts.
//! - [`List`] (`run/list`) and [`Changes`] (`run/changes`): every run of
//!   every workspace, kept current with the `seq` pattern of
//!   `sessions/list`.
//!
//! Every route takes the **daemon token** only.

use serde::{Deserialize, Serialize};

use super::terminal::TerminalId;
use super::workspace::WorkspaceId;
use crate::method::{Method, Topic};

pub use super::codes::{RUN_INVALID_CONFIG, RUN_START_FAILED, RUN_UNKNOWN_CONFIG, RUN_UNTRUSTED};

/// The repository's file, relative to the worktree root.
pub const SHARED_FILE: &str = ".coqo/run.toml";

/// Where a configuration is saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum RunSource {
    /// `.coqo/run.toml` in the repository, to commit and share. Its
    /// commands wait for the user's trust.
    File,
    /// `coqod`'s database, for the project: the default. The user wrote
    /// them, so they need no trust.
    Coqo,
}

/// A configuration as the user writes it, in the add and edit form or a
/// `[[config]]` table.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunConfigSpec {
    pub name: String,
    pub command: String,
    /// Relative to the root of the worktree it runs in; none for the root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// Relative to the root of the worktree it runs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_file: Option<String>,
    /// `${PORT}` and `${WORKTREE}` are filled in.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// Give it a port even without `${PORT}`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub port: bool,
    /// A regular expression the output matches once the service is ready
    /// (`run_wait_ready`); without one, ready is the port accepting
    /// connections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<String>,
}

/// One run configuration, as a client shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunConfig {
    /// Its name, unique in the workspace: also its id.
    pub name: String,
    pub source: RunSource,
    /// The command line, as written (before `${PORT}` is filled in).
    pub command: String,
    /// The pre-run step, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// The working directory, relative to the worktree root (`.` for it).
    pub cwd: String,
    /// The env file, relative to the worktree root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_file: Option<String>,
    /// The names of the inline env vars (their values are in `spec`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    /// Whether a run gets a port (`${PORT}` is used, or `port = true`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub port: bool,
    /// The output pattern that says it is ready, if one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<String>,
    /// The configuration as written (env values included), for the edit
    /// form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<RunConfigSpec>,
}

/// A problem with a configuration file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunProblem {
    /// The file, relative to the worktree root (absolute for the main
    /// checkout's, read by a checkout without one), or `coqo` for the
    /// database.
    pub file: String,
    /// The configuration it is about, if one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    pub message: String,
}

/// What trusting the shared file means: its content's hash and the
/// commands it holds, to show the user before any of them runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TrustRequest {
    /// SHA-256 of the file's bytes, in lowercase hex: pass it to [`Trust`].
    pub hash: String,
    /// Every configuration of the file, in its order.
    pub commands: Vec<TrustCommand>,
}

/// One configuration's commands, for the trust prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TrustCommand {
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
}

/// Result of [`Configs`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunConfigs {
    /// The file's first, in file order, then the ones saved in Coqo; one
    /// saved in Coqo with a file's one's name replaces it in place (with a
    /// problem).
    pub configs: Vec<RunConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<RunProblem>,
    /// The worktree root the files are read from.
    pub root: String,
    /// The file the configurations were read from: `root`'s, the main
    /// checkout's (absolute) when `root` has none, or absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Present while the shared file holds configurations the user has not
    /// trusted (in this content).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<TrustRequest>,
}

/// Names a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ConfigsParams {
    pub workspace: WorkspaceId,
}

/// Names one run: a configuration in a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RunParams {
    pub workspace: WorkspaceId,
    /// The configuration's name.
    pub config: String,
}

/// Params of [`Save`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SaveParams {
    pub workspace: WorkspaceId,
    /// The name of the configuration this replaces, saved in Coqo or in
    /// the file (it may be renamed, and move with `toFile`); none for a
    /// new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    pub config: RunConfigSpec,
    /// Save it to the repository's `.coqo/run.toml` instead of Coqo.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub to_file: bool,
}

/// Params of [`Move`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct MoveParams {
    pub workspace: WorkspaceId,
    /// The configuration's name.
    pub config: String,
    /// Where it goes.
    pub to: RunSource,
}

/// Params of [`Trust`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct TrustParams {
    pub workspace: WorkspaceId,
    /// [`TrustRequest::hash`], as the user saw it.
    pub hash: String,
}

/// A run's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum RunState {
    Running,
    /// The process ended by itself. `code` is `None` when a signal ended it.
    Exited {
        #[serde(default)]
        code: Option<i32>,
    },
    /// The user stopped it (`run/stop`, `run/restart`).
    Stopped,
}

impl RunState {
    pub fn is_running(self) -> bool {
        matches!(self, Self::Running)
    }

    /// It ended by itself with a failure (not stopped by the user).
    pub fn failed(self) -> bool {
        matches!(self, Self::Exited { code } if code != Some(0))
    }
}

/// One run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunInfo {
    pub workspace: WorkspaceId,
    /// The configuration's name.
    pub config: String,
    /// The terminal holding its output.
    pub terminal: TerminalId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(flatten)]
    pub state: RunState,
    /// When it started, in Unix milliseconds.
    pub started_at_ms: u64,
    /// When it ended, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<u64>,
    /// The command it runs, `${PORT}` left as written.
    pub command: String,
    /// The absolute directory it runs in.
    pub cwd: String,
    /// The agent session that started it (an editor tool, `run_start`);
    /// none when the user did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<RunAgent>,
}

/// The agent that started a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunAgent {
    /// Its session id.
    pub session: String,
    /// Its title when it started the run, if it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// A configuration Coqo found in the worktree's build files, for the user
/// to accept (saved with [`Save`]). It is never saved or run by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunSuggestion {
    /// The configuration it would be, its name unique in the project.
    pub spec: RunConfigSpec,
    /// The file it was found in, relative to the worktree root
    /// (`package.json`, `web/package.json`, `Procfile`, ...).
    pub from: String,
}

/// Result of [`Detect`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RunDetected {
    /// Suggestions in the order found, without the ones the project has
    /// already (the same command in the same directory).
    pub suggestions: Vec<RunSuggestion>,
}

/// Result of [`List`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RunList {
    /// Every run of every workspace (the latest per configuration).
    pub runs: Vec<RunInfo>,
    /// The `run/changes` seq this list reflects.
    pub seq: u64,
}

/// Params of [`List`] and [`Changes`] (none yet).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RunListParams {}

/// An event of [`Changes`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RunEvent {
    /// A run started, ended, or was stopped; carries it whole.
    Changed { run: RunInfo },
    /// A run was forgotten (its workspace was removed).
    Removed {
        workspace: WorkspaceId,
        config: String,
    },
}

/// `run/configs`: a workspace's run configurations.
#[derive(Debug)]
pub enum Configs {}
impl Method for Configs {
    const NAME: &'static str = "run/configs";
    type Params = ConfigsParams;
    type Result = RunConfigs;
}

/// `run/start`: run a configuration in a workspace. A run of it that is
/// running already is returned unchanged. [`RUN_UNTRUSTED`] (its data a
/// [`TrustRequest`]) for a shared configuration whose file is not trusted.
#[derive(Debug)]
pub enum Start {}
impl Method for Start {
    const NAME: &'static str = "run/start";
    type Params = RunParams;
    type Result = RunInfo;
}

/// `run/stop`: stop a run (SIGTERM, then SIGKILL after a grace period);
/// answers once it has exited. A run that isn't running is returned as it
/// is.
#[derive(Debug)]
pub enum Stop {}
impl Method for Stop {
    const NAME: &'static str = "run/stop";
    type Params = RunParams;
    type Result = RunInfo;
}

/// `run/restart`: stop the run if it runs, then start the configuration
/// again, read afresh, in a new terminal.
#[derive(Debug)]
pub enum Restart {}
impl Method for Restart {
    const NAME: &'static str = "run/restart";
    type Params = RunParams;
    type Result = RunInfo;
}

/// `run/clear`: empty a run's screen and scrollback.
#[derive(Debug)]
pub enum Clear {}
impl Method for Clear {
    const NAME: &'static str = "run/clear";
    type Params = RunParams;
    type Result = ();
}

/// `run/trust`: trust the workspace's shared file in the content whose
/// hash is given (for its whole project).
#[derive(Debug)]
pub enum Trust {}
impl Method for Trust {
    const NAME: &'static str = "run/trust";
    type Params = TrustParams;
    type Result = ();
}

/// `run/save`: add or change a configuration of the workspace's project
/// (every worktree of it lists it). Saved in Coqo, or with `toFile` in the
/// worktree's `.coqo/run.toml`; a changed one leaves the store it was in
/// when `toFile` says the other. Answers the
/// configurations as `run/configs` would. [`RUN_INVALID_CONFIG`] for a
/// configuration that does not check out or a name taken by another.
#[derive(Debug)]
pub enum Save {}
impl Method for Save {
    const NAME: &'static str = "run/save";
    type Params = SaveParams;
    type Result = RunConfigs;
}

/// `run/move`: move a configuration from Coqo to the worktree's
/// `.coqo/run.toml` or back, under the same name. Answers the
/// configurations. [`RUN_UNKNOWN_CONFIG`] when it is not where it moves
/// from.
#[derive(Debug)]
pub enum Move {}
impl Method for Move {
    const NAME: &'static str = "run/move";
    type Params = MoveParams;
    type Result = RunConfigs;
}

/// `run/delete`: remove a configuration saved in Coqo (a file's is removed
/// in its file). Answers the configurations. [`RUN_UNKNOWN_CONFIG`] when
/// Coqo has none of that name. Its runs go on.
#[derive(Debug)]
pub enum Delete {}
impl Method for Delete {
    const NAME: &'static str = "run/delete";
    type Params = RunParams;
    type Result = RunConfigs;
}

/// `run/detect`: run configurations suggested by the worktree's build
/// files (`package.json` scripts, cargo binaries, Spring Boot under Maven
/// or Gradle, `docker compose`, Makefile targets, `Procfile` entries).
/// Reads files only; runs and writes nothing.
#[derive(Debug)]
pub enum Detect {}
impl Method for Detect {
    const NAME: &'static str = "run/detect";
    type Params = ConfigsParams;
    type Result = RunDetected;
}

/// `run/list`: every run, with the `run/changes` seq.
#[derive(Debug)]
pub enum List {}
impl Method for List {
    const NAME: &'static str = "run/list";
    type Params = RunListParams;
    type Result = RunList;
}

/// `run/changes`: runs starting, ending and going away.
#[derive(Debug)]
pub enum Changes {}
impl Topic for Changes {
    const NAME: &'static str = "run/changes";
    type Params = RunListParams;
    type Event = RunEvent;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn run_info_wire_form() {
        let info = RunInfo {
            workspace: WorkspaceId("w1".into()),
            config: "API".into(),
            terminal: TerminalId(7),
            port: Some(43121),
            state: RunState::Exited { code: Some(1) },
            started_at_ms: 10,
            ended_at_ms: Some(20),
            command: "cargo run".into(),
            cwd: "/r".into(),
            agent: None,
        };
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(
            v,
            json!({
                "workspace": "w1", "config": "API", "terminal": 7, "port": 43121,
                "state": "exited", "code": 1, "startedAtMs": 10, "endedAtMs": 20,
                "command": "cargo run", "cwd": "/r",
            })
        );
        assert_eq!(serde_json::from_value::<RunInfo>(v).unwrap(), info);
        assert!(info.state.failed());
        assert!(!RunState::Stopped.failed());
        assert!(!RunState::Exited { code: Some(0) }.failed());
    }

    #[test]
    fn events_are_tagged() {
        let ev = RunEvent::Removed {
            workspace: WorkspaceId("w".into()),
            config: "Web".into(),
        };
        assert_eq!(
            serde_json::to_value(&ev).unwrap(),
            json!({"kind": "removed", "workspace": "w", "config": "Web"})
        );
    }
}
