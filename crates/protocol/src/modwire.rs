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
//! `protocol/ts/coqo-mod.ts`. What a mod may call is [`crate::modapi`];
//! `status/set` comes with the status items.
//!
//! **Views** (#927): coqod opens a view instance with [`ViewOpen`] when the
//! first window shows it and closes it with [`ViewClose`] when the last
//! one goes; the mod draws it with [`ViewRender`]. A click goes to the mod
//! as [`ViewEventCall`] (`view/event`), a palette command as [`CommandRun`];
//! either may answer with one action, which the window performs. A tree
//! and an action travel as JSON: coqod checks a tree's size
//! ([`MAX_TREE_BYTES`](crate::modview::MAX_TREE_BYTES),
//! [`MAX_NODES`](crate::modview::MAX_NODES),
//! [`MAX_DEPTH`](crate::modview::MAX_DEPTH)) and never parses it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::method::{Method, NotificationMethod};
use crate::modview::ViewEventKind;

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

/// `settings/changed`, coqod → mod: the user changed one of the mod's
/// settings (ADR 0055, "Mod settings"). Carries the full set, secrets
/// included, as `initialize` does. coqod never logs it.
#[derive(Debug)]
pub enum SettingsChanged {}
impl NotificationMethod for SettingsChanged {
    const NAME: &'static str = "settings/changed";
    type Params = SettingsChangedParams;
}

/// Params of `settings/changed`: the mod's settings after a change.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SettingsChangedParams {
    /// Every declared setting by key: the user's value, else the default.
    /// A secret is here when it is set. A setting with neither is absent.
    pub settings: SettingValues,
    /// The `required` settings without a value, by key.
    pub missing: Vec<String>,
}

/// A mod's settings by key, secrets included. Its `Debug` shows the keys
/// only, so a secret can't reach a log line through it.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct SettingValues(pub serde_json::Map<String, Value>);

impl std::fmt::Debug for SettingValues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// `log`, mod → coqod: a line for the mod's log in Settings → Mods.
#[derive(Debug)]
pub enum Log {}
impl NotificationMethod for Log {
    const NAME: &'static str = "log";
    type Params = LogParams;
}

/// Longest event id a view may send (`view/event`'s `id`), in bytes.
pub const MAX_EVENT_ID_BYTES: usize = 256;

/// `view/open`, coqod → mod: a window shows view `view` of this mod for
/// `workspace`. The mod answers with [`ViewRender`] for `instance`, now and
/// whenever the view should change, until [`ViewClose`]. Sent again after
/// a restart for every instance still shown.
#[derive(Debug)]
pub enum ViewOpen {}
impl NotificationMethod for ViewOpen {
    const NAME: &'static str = "view/open";
    type Params = ViewOpenParams;
}

/// `view/close`, coqod → mod: no window shows the instance any more.
#[derive(Debug)]
pub enum ViewClose {}
impl NotificationMethod for ViewClose {
    const NAME: &'static str = "view/close";
    type Params = ViewCloseParams;
}

/// `view/render`, mod → coqod: the instance's whole tree (and a tab's
/// title). The latest wins: coqod passes on at most one tree per 50 ms per
/// instance.
#[derive(Debug)]
pub enum ViewRender {}
impl NotificationMethod for ViewRender {
    const NAME: &'static str = "view/render";
    type Params = ViewRenderParams;
}

/// `view/event`, coqod → mod: the user clicked, submitted or changed
/// something in an instance. Answered within 10 s, with an action or none.
#[derive(Debug)]
pub enum ViewEventCall {}
impl Method for ViewEventCall {
    const NAME: &'static str = "view/event";
    type Params = ViewEventParams;
    type Result = ActionResult;
}

/// `command/run`, coqod → mod: the user ran one of the mod's palette
/// commands. Answered within 30 s, with an action or none.
#[derive(Debug)]
pub enum CommandRun {}
impl Method for CommandRun {
    const NAME: &'static str = "command/run";
    type Params = CommandRunParams;
    type Result = ActionResult;
}

/// `question/answered`, coqod → mod, with `questions.write`: the user
/// answered or dismissed one of the mod's questions (`mod/createQuestion`).
/// Sent to the running process only; a mod that isn't running then
/// doesn't hear it.
#[derive(Debug)]
pub enum QuestionAnswered {}
impl NotificationMethod for QuestionAnswered {
    const NAME: &'static str = "question/answered";
    type Params = QuestionAnsweredParams;
}

/// Params of `question/answered`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct QuestionAnsweredParams {
    /// The question.
    pub question: crate::methods::questions::QuestionId,
    /// The user's answer; absent when they dismissed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<crate::methods::questions::QuestionAnswer>,
}

/// Where a view is shown: one of the manifest's `tabs` or `panes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ViewKind {
    /// A tab of the dock.
    Tab,
    /// A pane of the side menu.
    Pane,
}

/// Params of `view/open`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ViewOpenParams {
    /// The instance: what `view/render`, `view/event` and `view/close` name.
    /// One per view, workspace and params, shared by every window showing it.
    pub instance: u64,
    /// The tab's or pane's id in the manifest.
    pub view: String,
    /// Whether it is a tab or a pane.
    pub kind: ViewKind,
    /// The workspace it shows.
    pub workspace: String,
    /// What the tab was opened with (`open_tab`'s `params`); `null` if none.
    #[serde(default)]
    pub params: Value,
}

/// Params of `view/close`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ViewCloseParams {
    /// The instance that closed.
    pub instance: u64,
}

/// Params of `view/render`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ViewRenderParams {
    /// The instance `view/open` named.
    pub instance: u64,
    /// The whole tree. At most 1 MiB of JSON, 5,000 nodes and 32 levels;
    /// a bigger one is dropped and the view says it is too large.
    #[cfg_attr(test, schemars(with = "crate::modview::ViewNode"))]
    pub tree: Value,
    /// A tab's title; the manifest's until a render sets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Params of `view/event`, and of `mods/event` (the UI → coqod).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ViewEventParams {
    /// The instance the event happened in.
    pub instance: u64,
    /// The button's, row's, input's or select's id; at most 256 bytes.
    pub id: String,
    /// What happened.
    pub kind: ViewEventKind,
    /// The input's or select's value, for `submit` and `change`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The current value of every `input` and `select` in the view, by id,
    /// from the window that sent the event.
    #[serde(default)]
    pub values: BTreeMap<String, String>,
}

/// Params of `command/run`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CommandRunParams {
    /// The command's id in the manifest.
    pub command: String,
    /// The workspace of the window it was run in, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

/// Result of `view/event` and `command/run` (and of `mods/event` and
/// `mods/runCommand`): at most one action, which the window the gesture
/// came from performs. coqod passes it on as it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    /// The action, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(with = "Option<crate::modview::ViewAction>"))]
    pub action: Option<Value>,
}

/// Params of `initialize`. coqod never logs them: `settings` may hold a
/// secret.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    /// The mod's own settings by key (ADR 0055, "Mod settings"): the user's
    /// value, else the default; secrets included, from the keychain. A
    /// setting with neither is absent.
    #[serde(default)]
    pub settings: SettingValues,
    /// The `required` settings without a value, by key.
    #[serde(default)]
    pub missing: Vec<String>,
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
// `LogParams` in the mod schema is `git/log`'s, which the mod API has.
#[cfg_attr(test, schemars(rename = "ModLogParams"))]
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
            settings: SettingValues(
                [("token".to_owned(), json!("s3cr3t-canary"))]
                    .into_iter()
                    .collect(),
            ),
            missing: vec![],
        };
        // Its `Debug` names the keys, never a value.
        let debug = format!("{params:?}");
        assert!(
            debug.contains("token") && !debug.contains("s3cr3t-canary"),
            "{debug}"
        );
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({
                "api": 1,
                "coqo": { "version": "0.4.2" },
                "mod": { "id": "me.notes", "dir": "/m", "dataDir": "/d" },
                "granted": ["git.read"],
                "methods": [],
                "primitives": [],
                "settings": { "token": "s3cr3t-canary" },
                "missing": [],
            })
        );
        let log: LogParams =
            serde_json::from_value(json!({ "level": "warn", "message": "hi" })).unwrap();
        assert_eq!(log.level, LogLevel::Warn);
    }

    #[test]
    fn view_messages_on_the_wire() {
        let open = ViewOpenParams {
            instance: 7,
            view: "recent".into(),
            kind: ViewKind::Pane,
            workspace: "ws-1".into(),
            params: Value::Null,
        };
        assert_eq!(
            serde_json::to_value(&open).unwrap(),
            json!({ "instance": 7, "view": "recent", "kind": "pane", "workspace": "ws-1", "params": null })
        );
        // A render without a title, and an event without `values`.
        let render: ViewRenderParams = serde_json::from_value(
            json!({ "instance": 7, "tree": { "type": "text", "text": "hi" } }),
        )
        .unwrap();
        assert_eq!(render.title, None);
        let event: ViewEventParams =
            serde_json::from_value(json!({ "instance": 7, "id": "retry", "kind": "click" }))
                .unwrap();
        assert!(event.values.is_empty());
        // No action is `{}`.
        assert_eq!(
            serde_json::to_value(ActionResult::default()).unwrap(),
            json!({})
        );
        let run = CommandRunParams {
            command: "refresh".into(),
            workspace: None,
        };
        assert_eq!(
            serde_json::to_value(run).unwrap(),
            json!({ "command": "refresh" })
        );
    }
}
