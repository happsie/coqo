// SPDX-License-Identifier: Apache-2.0

//! What coqod and a mod say to each other over the mod's stdin and stdout
//! (ADR 0055, "coqod ↔ mod: stdio").
//!
//! Newline-delimited JSON-RPC 2.0: one message per line, UTF-8, `\n`, at
//! most [`MAX_LINE_BYTES`] a line. coqod starts with [`Initialize`] and ends
//! with [`Shutdown`]; the mod writes its own log lines with [`Log`].
//!
//! These types are what mod authors build against: the schema test writes
//! them into `protocol/schema/coqo-mod.schema.json` and
//! `protocol/ts/coqo-mod.ts`. The view messages (`view/*`, `command/run`,
//! `status/set`) come with #927, the allowlisted methods with #928.

use serde::{Deserialize, Serialize};

use crate::method::{Method, NotificationMethod};

/// Longest line either side may write, in bytes, without its `\n`. A longer
/// line from a mod is a protocol violation: coqod restarts it as a crash.
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

/// `initialize`, coqod → mod, the first message on a new process. The mod
/// answers with the `api` it speaks, which must be its manifest's; anything
/// else, an error or no answer within 10 s is a failed start.
#[derive(Debug)]
pub enum Initialize {}
impl Method for Initialize {
    const NAME: &'static str = "initialize";
    type Params = InitializeParams;
    type Result = InitializeResult;
}

/// `shutdown`, coqod → mod: the mod is being stopped. It answers `{}` within
/// 2 s, then coqod closes its stdin and stops its process group.
#[derive(Debug)]
pub enum Shutdown {}
impl Method for Shutdown {
    const NAME: &'static str = "shutdown";
    type Params = ShutdownParams;
    type Result = ShutdownResult;
}

/// `log`, mod → coqod: a line for the mod's log in Settings → Mods.
#[derive(Debug)]
pub enum Log {}
impl NotificationMethod for Log {
    const NAME: &'static str = "log";
    type Params = LogParams;
}

/// Params of `initialize`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    /// The mod API coqod speaks with this mod: its manifest's `api`.
    pub api: u32,
    /// Which Coqo it runs in.
    pub coqo: CoqoInfo,
    /// The mod itself.
    #[serde(rename = "mod")]
    pub this: ModSelf,
    /// The `coqo` permissions the user granted, by id (`workspace.read`).
    pub granted: Vec<String>,
    /// The protocol methods this Coqo lets a mod call (with their
    /// permission granted), for feature checks.
    pub methods: Vec<String>,
    /// The view tree primitives this Coqo draws, for feature checks.
    pub primitives: Vec<String>,
}

/// `initialize`'s `coqo`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CoqoInfo {
    /// Coqo's version, `0.4.2`.
    pub version: String,
}

/// `initialize`'s `mod`: where the mod is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModSelf {
    /// Its id, as in its manifest.
    pub id: String,
    /// Its folder (also its working directory and `COQO_MOD_DIR`).
    pub dir: String,
    /// Its own data folder, kept across updates (`COQO_MOD_DATA`).
    pub data_dir: String,
}

/// Result of `initialize`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    /// The mod API the mod speaks; must equal its manifest's `api`.
    pub api: u32,
}

/// Params of `shutdown`: none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ShutdownParams {}

/// Result of `shutdown`: `{}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ShutdownResult {}

/// Params of `log`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LogParams {
    /// How much it matters.
    pub level: LogLevel,
    /// The line. Longer than 8 KiB is cut.
    pub message: String,
}

/// A log line's level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    /// Something failed.
    Error,
    /// Something looks wrong.
    Warn,
    /// What it is doing.
    Info,
    /// Details for the mod's author.
    Debug,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn initialize_is_camel_case_with_a_mod_key() {
        let params = InitializeParams {
            api: 1,
            coqo: CoqoInfo {
                version: "0.4.2".into(),
            },
            this: ModSelf {
                id: "me.notes".into(),
                dir: "/m".into(),
                data_dir: "/d".into(),
            },
            granted: vec!["git.read".into()],
            methods: vec![],
            primitives: vec![],
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({
                "api": 1,
                "coqo": { "version": "0.4.2" },
                "mod": { "id": "me.notes", "dir": "/m", "dataDir": "/d" },
                "granted": ["git.read"],
                "methods": [],
                "primitives": [],
            })
        );
        let log: LogParams =
            serde_json::from_value(json!({ "level": "warn", "message": "hi" })).unwrap();
        assert_eq!(log.level, LogLevel::Warn);
    }
}
