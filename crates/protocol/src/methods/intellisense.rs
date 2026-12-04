// SPDX-License-Identifier: Apache-2.0

//! `intellisense/*`: the ⚡ bolt (PLAN §7.1.1, issue #48), the
//! `coqo.intellisense@1` service.
//!
//! Syntax highlighting is always on. Language servers run only when the
//! user switches a language on in the bolt, or an agent's language tool
//! wakes one (when the user lets agents do that). This service decides,
//! per workspace and language, and drives [`lsp/start`](super::lsp::Start)
//! and [`lsp/stop`](super::lsp::Stop).
//!
//! **A language** is one switch: the languages of a server Coqo knows
//! (Kotlin, Java, TypeScript, …), keyed by the server's first language id
//! (`kotlin`). Java and Kotlin are two languages, each with its own switch.
//! A language with several servers (Java, Kotlin, PHP) runs one of them
//! (ADR 0049): the one the user picks (`intellisense.<language>.server`),
//! else the first one installed; a missing pick shows as missing, and
//! nothing runs in its place. JetBrains' IntelliJ server runs only when
//! picked; when Java and Kotlin both pick it, one process per project root
//! serves both, and both rows name it (ADR 0047).
//!
//! **On or off** comes from, in order: the bolt's switch for the workspace
//! (persisted with the workspace), `intellisense.<language>.enabled` in the
//! workspace's `.coqo/settings.toml`, the same key in the user's
//! `settings.toml`, and off.
//!
//! **Access:** daemon token only. Agents reach a server through their
//! language tools, which ask the service first (the agent policy).

use serde::{Deserialize, Serialize};

use super::lsp::{InstallInfo, Progress};
use super::workspace::WorkspaceId;
use crate::method::{Method, Topic};

/// What a language's server is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum LanguageState {
    /// Not running: off, or on and stopped while idle. Syntax only.
    Sleeping,
    /// Spawned, initializing (or restarting after a crash).
    Starting,
    /// Running, importing or indexing the project.
    Indexing,
    /// Running and idle: full intellisense.
    Ready,
    /// It kept crashing; switch it off and on again.
    Failed,
    /// Its server is not installed.
    Missing,
    /// Its server is being installed.
    Installing,
}

/// Why a language is on or off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum OnSource {
    /// Nothing sets it: off.
    Default,
    /// `intellisense.<language>.enabled` in the user's settings.
    User,
    /// `intellisense.<language>.enabled` in the workspace's `.coqo/settings.toml`.
    Repository,
    /// The bolt's switch, for this workspace.
    Workspace,
}

/// One language of the bolt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LanguageInfo {
    /// Its key (`kotlin`): the server's first language id.
    pub id: String,
    /// Its name (`Kotlin`).
    pub name: String,
    /// File extensions it covers, without the dot (`kt`, `kts`).
    pub extensions: Vec<String>,
    /// The server that runs for it (`kotlin-lsp`).
    pub server: String,
    /// Its short name for the bolt (`kotlin-lsp`, `jdtls`).
    pub server_label: String,
    /// The user wants it on.
    pub on: bool,
    /// Where `on` comes from.
    pub source: OnSource,
    /// Running only because an agent's tool woke it; it sleeps again after
    /// the agents' idle time.
    pub woken_by_agent: bool,
    /// What it is doing.
    pub state: LanguageState,
    /// Resident memory of its processes now, while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rss_bytes: Option<u64>,
    /// About how much memory it takes when on: the most it took in this
    /// workspace before, else a typical figure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_bytes: Option<u64>,
    /// Files of the language in the workspace (0 when it is on without
    /// any).
    pub files: u64,
    /// Work in progress (importing, indexing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    /// The last error (a crash, a failed install), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// How Coqo could install its server, when it is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<InstallInfo>,
    /// What the user must bring when its server is missing and Coqo will
    /// not install it (JetBrains' IntelliJ server: the user's own install
    /// and license, #460). Never offered for install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Needs>,
    /// Starting or loading the project, its server has said nothing for a
    /// while: it may be stuck (#516). `message` says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stalled: bool,
    /// Its server's log (absolute path; stderr and the LSP messages), while
    /// it has one (#516).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    /// A question its server asks, answered with one click on the row
    /// ([`Answer`]): trust a Gradle wrapper (#687).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<super::lsp::Ask>,
    /// Which copy of its server runs and why another was skipped, for the
    /// tooltip; not a problem (#817): "Your kotlin-lsp at <path> has
    /// expired; using Coqo's."
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The copy of its server that would run has expired and doesn't run
    /// (#817: the user's `lsp.<id>.command` names it, or Coqo's own did):
    /// the row says "expired", and `message` what to do.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expired: bool,
}

/// A server the user brings themselves: what to say, and where its docs
/// are.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Needs {
    /// "Needs JetBrains' IntelliJ server (your license)".
    pub label: String,
    /// Its own docs.
    pub url: String,
}

/// Params of [`List`] and the [`Changes`] topic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ListParams {
    /// The workspace.
    pub workspace: WorkspaceId,
}

/// Result of [`List`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ListResult {
    /// The languages found in the workspace (by its files' extensions),
    /// and any language that is on or awake without files, in the
    /// registry's order.
    pub languages: Vec<LanguageInfo>,
    /// Agents' language tools may wake a sleeping server
    /// (`intellisense.agents_wake`).
    pub agents_wake: bool,
    /// Minutes an agent-woken server stays up after the agents' last call
    /// (`intellisense.agent_idle_minutes`).
    pub agent_idle_minutes: u32,
    /// The file index was still being built: more languages may come.
    pub indexing: bool,
}

/// Params of [`Set`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SetParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The language's key (`kotlin`).
    pub language: String,
    /// On (start its server) or off (stop it and free its memory).
    pub on: bool,
}

/// Params of [`Install`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct InstallParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The language whose server to install.
    pub language: String,
}

/// Params of [`Answer`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct AnswerParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The language whose row asks.
    pub language: String,
    /// The question's value as the row showed it: the answer is refused if
    /// the row asks something else by now.
    pub value: String,
}

/// An event of [`Changes`]: something about the workspace's languages
/// changed; list them again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LanguagesChanged {
    /// The language that changed, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

macro_rules! method {
    ($(#[$doc:meta])* $ty:ident, $name:literal, $params:ty, $result:ty) => {
        $(#[$doc])*
        #[derive(Debug)]
        pub enum $ty {}
        impl Method for $ty {
            const NAME: &'static str = $name;
            type Params = $params;
            type Result = $result;
        }
    };
}

method!(
    /// `intellisense/list`: the bolt's languages for a workspace, their
    /// state and memory. The first call for a workspace also starts the
    /// languages that should be on.
    List,
    "intellisense/list",
    ListParams,
    ListResult
);
method!(
    /// `intellisense/set`: switch a language on or off for the workspace,
    /// and remember it. Off stops its server cleanly (its index caches on
    /// disk stay). On starts it, installing it first when it is missing and
    /// Coqo can (#452).
    Set,
    "intellisense/set",
    SetParams,
    LanguageInfo
);
method!(
    /// `intellisense/install`: install a missing language server with
    /// Coqo's pinned, verified install (#452; what it fetches is in
    /// `langservers/list`). Fails when Coqo can't install it here (its
    /// runtime is missing) or the install fails; with
    /// [`UNSUPPORTED`](super::codes::UNSUPPORTED) when the daemon has no
    /// installer.
    Install,
    "intellisense/install",
    InstallParams,
    LanguageInfo
);

method!(
    /// `intellisense/answer`: answer the question a language's row asks
    /// ([`LanguageInfo::ask`]) with its one action, then restart the
    /// language's server (#687).
    Answer,
    "intellisense/answer",
    AnswerParams,
    LanguageInfo
);

/// `intellisense/changes`: a workspace's languages changed (a switch, a
/// server's state, an install); list them again. Live only.
#[derive(Debug)]
pub enum Changes {}
impl Topic for Changes {
    const NAME: &'static str = "intellisense/changes";
    type Params = ListParams;
    type Event = LanguagesChanged;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn language_wire_shape() {
        let l = LanguageInfo {
            id: "kotlin".into(),
            name: "Kotlin".into(),
            extensions: vec!["kt".into()],
            server: "kotlin-lsp".into(),
            server_label: "kotlin-lsp".into(),
            on: true,
            source: OnSource::Workspace,
            woken_by_agent: false,
            state: LanguageState::Ready,
            rss_bytes: Some(1),
            estimate_bytes: None,
            files: 3,
            progress: None,
            message: None,
            install: None,
            needs: None,
            stalled: false,
            log: None,
            ask: None,
            note: None,
            expired: false,
        };
        assert_eq!(
            serde_json::to_value(&l).unwrap(),
            json!({"id": "kotlin", "name": "Kotlin", "extensions": ["kt"],
                   "server": "kotlin-lsp", "serverLabel": "kotlin-lsp", "on": true,
                   "source": "workspace", "wokenByAgent": false, "state": "ready",
                   "rssBytes": 1, "files": 3})
        );
        let missing = LanguageInfo {
            state: LanguageState::Missing,
            needs: Some(Needs {
                label: "Needs JetBrains' IntelliJ server (your license)".into(),
                url: "https://example.com/docs".into(),
            }),
            ..l
        };
        assert_eq!(
            serde_json::to_value(&missing).unwrap()["needs"],
            json!({"label": "Needs JetBrains' IntelliJ server (your license)", "url": "https://example.com/docs"})
        );
    }
}
