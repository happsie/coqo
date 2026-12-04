// SPDX-License-Identifier: Apache-2.0

//! `langservers/*`: the language servers Coqo installs for the user (#452,
//! ADR 0045), shown in Settings, Language servers.
//!
//! Turning a language on (in Settings or the ⚡ bolt) is the consent to
//! install its server when none is found. Coqo installs it under its data
//! folder (`<data>/language-servers/<id>/<version>/`), never system-wide:
//! a pinned npm package with the user's own npm, a release download
//! verified against a pinned SHA-256, or `go install` with the user's Go.
//! A server the user has (their `lsp.<id>.command`, or on `PATH`) is always
//! used instead.
//!
//! **Access:** daemon token only.

use serde::{Deserialize, Serialize};

use super::lsp::{CommandSource, Progress};
use super::workspace::WorkspaceId;
use crate::method::{Method, Topic};

/// What installing a server would fetch: the confirm line before the first
/// install ("Downloads kotlin-server-271.3588.0.tar.gz (358 MB) from
/// download.jetbrains.com").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InstallOffer {
    /// `npm`, `archive`, `goInstall` or `pip`.
    pub method: String,
    /// The npm package, the file, or the Go module.
    pub what: String,
    /// The version Coqo pins.
    pub version: String,
    /// Where it comes from: the download's URL, `registry.npmjs.org` (or
    /// the user's npm registry), or the Go module proxy.
    pub from: String,
    /// How big: exact for a download, about for npm and Go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// `bytes` is an estimate.
    #[serde(default)]
    pub approximate: bool,
    /// What it needs to run or install (`node >= 18`, `java >= 25`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
}

/// The program that runs a server now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InUse {
    /// Its path.
    pub path: String,
    /// The user's (their setting, or on `PATH`) or Coqo's.
    pub source: CommandSource,
    /// A managed install's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// One server of the Language servers page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ManagedServer {
    /// The server's id (`kotlin-lsp`).
    pub id: String,
    /// Its name.
    pub name: String,
    /// The languages it serves.
    pub languages: Vec<String>,
    /// What runs it now; `None`: not installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_use: Option<InUse>,
    /// Coqo's installs of it, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installed: Vec<String>,
    /// The version this Coqo pins, when it can install it at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<String>,
    /// The pinned version, when Coqo's install in use is another (a newer
    /// Coqo pins a newer one): offer Update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    /// The other version kept, to roll back to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// What an install fetches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<InstallOffer>,
    /// Why Coqo can't install it here (no Node, Java too old, no download
    /// for this platform).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
    /// An install running, with its progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installing: Option<Progress>,
    /// Why the last install failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What the user must bring, for a server Coqo never installs
    /// (JetBrains' IntelliJ server).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<super::intellisense::Needs>,
    /// Where it was looked for, when it is missing and Coqo never installs
    /// it (#515).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tried: Vec<String>,
    /// Which copy runs and why another was skipped, or that the one in use
    /// has expired (#817): "Your kotlin-lsp at <path> has expired; using
    /// Coqo's."
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Params of [`List`] and [`Changes`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ListParams {
    /// The workspace whose projects are looked in: a server a project
    /// brings (`node_modules/.bin/vtsls`) is in use there (#487). `None`:
    /// none is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceId>,
}

/// Result of [`List`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ListResult {
    /// Every server Coqo knows, in registry order.
    pub servers: Vec<ManagedServer>,
}

/// Params naming one server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ServerParams {
    /// The server's id.
    pub server: String,
}

/// An event of [`Changes`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ServersChanged {
    /// The server that changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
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
    /// `langservers/list`: every server, what runs it, Coqo's installs.
    List,
    "langservers/list",
    ListParams,
    ListResult
);
method!(
    /// `langservers/install`: install (or update to) the pinned version, in
    /// the background; follow [`Changes`]. Fails when Coqo can't install it
    /// here (`blocked`).
    Install,
    "langservers/install",
    ServerParams,
    ManagedServer
);
method!(
    /// `langservers/cancel`: stop a running install; nothing of it stays.
    Cancel,
    "langservers/cancel",
    ServerParams,
    ManagedServer
);
method!(
    /// `langservers/remove`: delete Coqo's installs of a server (its
    /// folder). The user's own is never touched.
    Remove,
    "langservers/remove",
    ServerParams,
    ManagedServer
);
method!(
    /// `langservers/rollback`: use the previous version kept.
    Rollback,
    "langservers/rollback",
    ServerParams,
    ManagedServer
);

/// `langservers/changes`: a server's install changed (progress, done,
/// removed); list again. Live only.
#[derive(Debug)]
pub enum Changes {}
impl Topic for Changes {
    const NAME: &'static str = "langservers/changes";
    type Params = ListParams;
    type Event = ServersChanged;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn server_wire_shape() {
        let s = ManagedServer {
            id: "gopls".into(),
            name: "Go (gopls)".into(),
            languages: vec!["go".into()],
            in_use: Some(InUse {
                path: "/d/gopls".into(),
                source: CommandSource::Managed,
                version: Some("v0.24.0".into()),
            }),
            installed: vec!["v0.24.0".into()],
            pinned: Some("v0.24.0".into()),
            update: None,
            previous: None,
            offer: None,
            blocked: None,
            installing: None,
            error: None,
            needs: None,
            tried: vec![],
            note: None,
        };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            json!({"id": "gopls", "name": "Go (gopls)", "languages": ["go"],
                   "inUse": {"path": "/d/gopls", "source": "managed", "version": "v0.24.0"},
                   "installed": ["v0.24.0"], "pinned": "v0.24.0"})
        );
    }
}
