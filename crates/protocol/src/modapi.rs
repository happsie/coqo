// SPDX-License-Identifier: Apache-2.0

//! The mod API (ADR 0055, "Trust and permissions"): which protocol methods
//! and topics a mod may ask Coqo for over its stdio channel, and which
//! permission each needs.
//!
//! [`ALLOWLIST`] is the one table of api 1. coqod answers a mod's request
//! whose name is in it, and whose permission the user granted, as the
//! daemon would answer the UI; everything else is
//! [`MOD_FORBIDDEN`](crate::methods::codes::MOD_FORBIDDEN) before any
//! handler runs. The table is public API for mod authors: the schema test
//! writes each entry's params and result into
//! `protocol/schema/coqo-mod.schema.json`, so a change to one shows in that
//! file's diff, and coqod pins that every entry is a real route of its kind
//! and none is on [`never_allowlisted`]'s list.
//!
//! Besides protocol methods, a mod has methods of its own (`mod/…`,
//! [`AllowedKind::Mod`]), which coqod serves itself: the keychain
//! ([`SecretGet`], [`SecretSet`], [`SecretDelete`]) for now; the writes
//! (#938) add theirs.

use serde::{Deserialize, Serialize};

use crate::method::{Method, Topic};
use crate::methods::{agents, editor, fs, git, search, symbols, workspace};
use crate::secret::Secret;

/// What an allowlist entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AllowedKind {
    /// A request the daemon's router serves.
    Method,
    /// A topic the daemon's router serves, through `coqo/subscribe`.
    Topic,
    /// A mod-only request (`mod/…`) the mod API serves itself.
    Mod,
}

/// One entry of the allowlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Allowed {
    /// The method or topic name.
    pub name: &'static str,
    /// Method, topic, or mod-only method.
    pub kind: AllowedKind,
    /// The permission it needs, by id (`git.read`), as in a manifest's
    /// `[permissions] coqo`.
    pub permission: &'static str,
}

impl Allowed {
    /// The router's method `M`, with `permission`.
    pub const fn method<M: Method>(permission: &'static str) -> Self {
        Self {
            name: M::NAME,
            kind: AllowedKind::Method,
            permission,
        }
    }

    /// The router's topic `T`, with `permission`.
    pub const fn topic<T: Topic>(permission: &'static str) -> Self {
        Self {
            name: T::NAME,
            kind: AllowedKind::Topic,
            permission,
        }
    }

    /// The mod-only method `M`, with `permission`.
    pub const fn own<M: Method>(permission: &'static str) -> Self {
        Self {
            name: M::NAME,
            kind: AllowedKind::Mod,
            permission,
        }
    }
}

/// `workspace.read`: workspace files.
pub const WORKSPACE_READ: &str = "workspace.read";
/// `git.read`: git.
pub const GIT_READ: &str = "git.read";
/// `agents.read`: agent chats.
pub const AGENTS_READ: &str = "agents.read";
/// `editor.read`: open files and the selection.
pub const EDITOR_READ: &str = "editor.read";
/// `keychain`: the mod's own keys in the OS keychain.
pub const KEYCHAIN: &str = "keychain";

/// The mod API, api 1: every method and topic a mod may use, with the
/// permission each needs (ADR 0055's permission table). Only additive
/// changes within api 1.
pub const ALLOWLIST: &[Allowed] = &[
    // workspace.read
    Allowed::method::<workspace::List>(WORKSPACE_READ),
    Allowed::method::<workspace::Get>(WORKSPACE_READ),
    Allowed::method::<fs::ListDir>(WORKSPACE_READ),
    Allowed::method::<fs::Stat>(WORKSPACE_READ),
    Allowed::method::<fs::ReadFile>(WORKSPACE_READ),
    Allowed::method::<fs::Find>(WORKSPACE_READ),
    Allowed::topic::<fs::Changes>(WORKSPACE_READ),
    Allowed::topic::<search::Run>(WORKSPACE_READ),
    Allowed::method::<symbols::Search>(WORKSPACE_READ),
    // git.read
    Allowed::method::<git::Status>(GIT_READ),
    Allowed::method::<git::Untracked>(GIT_READ),
    Allowed::method::<git::Diff>(GIT_READ),
    Allowed::method::<git::DiffFiles>(GIT_READ),
    Allowed::method::<git::Log>(GIT_READ),
    Allowed::method::<git::Branches>(GIT_READ),
    Allowed::method::<git::Blame>(GIT_READ),
    Allowed::method::<git::CommitDetails>(GIT_READ),
    Allowed::method::<git::Worktrees>(GIT_READ),
    Allowed::topic::<git::Changes>(GIT_READ),
    // agents.read
    Allowed::method::<agents::List>(AGENTS_READ),
    Allowed::method::<agents::Get>(AGENTS_READ),
    Allowed::topic::<agents::Changes>(AGENTS_READ),
    // editor.read
    Allowed::method::<editor::GetContext>(EDITOR_READ),
    // keychain
    Allowed::own::<SecretGet>(KEYCHAIN),
    Allowed::own::<SecretSet>(KEYCHAIN),
    Allowed::own::<SecretDelete>(KEYCHAIN),
];

/// The allowlist entry named `name`, if there is one.
pub fn allowed(name: &str) -> Option<&'static Allowed> {
    ALLOWLIST.iter().find(|a| a.name == name)
}

/// What no api may ever allowlist (ADR 0055): a name ending in `/` stands
/// for every method under it. Agent sessions are covered by
/// [`SESSION_READS`]: every other `sessions/…` method drives one.
pub const NEVER_ALLOWLISTED: &[&str] = &[
    "secrets/",
    "codehosts/",
    "settings/set",
    "update/",
    "sessions/prompt",
    "questions/ask",
    "questions/reply",
    "agents/",
    "terminal/",
    "mcp/",
    "buffer/",
];

/// The only `sessions/…` names a mod may ever be allowed: they read.
pub const SESSION_READS: &[&str] = &["sessions/list", "sessions/get", "sessions/changes"];

/// Whether `name` is one no api may ever allowlist: on
/// [`NEVER_ALLOWLISTED`], or a `sessions/…` method other than
/// [`SESSION_READS`].
pub fn never_allowlisted(name: &str) -> bool {
    let listed = NEVER_ALLOWLISTED.iter().any(|never| {
        if never.ends_with('/') {
            name.starts_with(never)
        } else {
            name == *never
        }
    });
    listed || (name.starts_with("sessions/") && !SESSION_READS.contains(&name))
}

/// The `data` of a [`MOD_FORBIDDEN`](crate::methods::codes::MOD_FORBIDDEN)
/// answer to a mod.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModForbidden {
    /// The method or topic it asked for.
    pub method: String,
    /// The permission it needs, when it is in the mod API; absent when a
    /// mod may not call it at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
}

/// Longest keychain name a mod may use, in bytes.
pub const MAX_SECRET_NAME: usize = 64;

/// Why `name` isn't a keychain name a mod may use, or `None` when it is:
/// `^[a-z0-9_.-]{1,64}$`, and no `..`.
pub fn secret_name_problem(name: &str) -> Option<String> {
    let shown = name.escape_debug();
    if name.is_empty() || name.len() > MAX_SECRET_NAME {
        return Some(format!(
            "`{shown}` isn't a keychain name: it has 1 to {MAX_SECRET_NAME} characters"
        ));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-'))
    {
        return Some(format!(
            "`{shown}` isn't a keychain name: it may only have lowercase letters, digits, `_`, `.` and `-`"
        ));
    }
    if name.contains("..") {
        return Some(format!("`{shown}` isn't a keychain name: it has `..`"));
    }
    None
}

/// `mod/secretGet`, mod → coqod, with `keychain`: the value the mod stored
/// under `name`, or `null`.
#[derive(Debug)]
pub enum SecretGet {}
impl Method for SecretGet {
    const NAME: &'static str = "mod/secretGet";
    type Params = SecretNameParams;
    type Result = SecretGetResult;
}

/// `mod/secretSet`, mod → coqod, with `keychain`: store `value` under
/// `name`, replacing what was there.
#[derive(Debug)]
pub enum SecretSet {}
impl Method for SecretSet {
    const NAME: &'static str = "mod/secretSet";
    type Params = SecretSetParams;
    type Result = SecretSetResult;
}

/// `mod/secretDelete`, mod → coqod, with `keychain`: delete `name`'s value.
#[derive(Debug)]
pub enum SecretDelete {}
impl Method for SecretDelete {
    const NAME: &'static str = "mod/secretDelete";
    type Params = SecretNameParams;
    type Result = SecretDeleteResult;
}

/// Params of `mod/secretGet` and `mod/secretDelete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretNameParams {
    /// The mod's own name for it: `^[a-z0-9_.-]{1,64}$`, without `..`.
    pub name: String,
}

/// Result of `mod/secretGet`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretGetResult {
    /// The value, or `null` when nothing is stored under the name.
    pub value: Option<Secret>,
}

/// Params of `mod/secretSet`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretSetParams {
    /// The mod's own name for it: `^[a-z0-9_.-]{1,64}$`, without `..`.
    pub name: String,
    /// The value. Must not be empty: delete the name instead.
    pub value: Secret,
}

/// Result of `mod/secretSet`: `{}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SecretSetResult {}

/// Result of `mod/secretDelete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretDeleteResult {
    /// Whether there was a value to delete.
    pub deleted: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_mod_methods_are_under_mod() {
        let mut names: Vec<&str> = ALLOWLIST.iter().map(|a| a.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ALLOWLIST.len(), "an entry is listed twice");
        for entry in ALLOWLIST {
            assert_eq!(
                entry.kind == AllowedKind::Mod,
                entry.name.starts_with("mod/"),
                "{entry:?}"
            );
            assert!(!never_allowlisted(entry.name), "{entry:?}");
        }
    }

    #[test]
    fn the_never_list_covers_prefixes_and_agent_sessions() {
        for name in [
            "secrets/list",
            "secrets/set",
            "codehosts/token",
            "settings/set",
            "update/install",
            "sessions/prompt",
            "sessions/create",
            "sessions/cancel",
            "questions/ask",
            "questions/reply",
            "agents/providers",
            "terminal/write",
            "mcp/call",
            "buffer/open",
        ] {
            assert!(never_allowlisted(name), "{name}");
        }
        for name in [
            "settings/get",
            "sessions/list",
            "sessions/get",
            "sessions/changes",
            "git/status",
            "questions/list",
        ] {
            assert!(!never_allowlisted(name), "{name}");
        }
    }

    #[test]
    fn keychain_names() {
        for good in ["token", "jira.token", "a_b-c.d", "0", &"x".repeat(64)] {
            assert_eq!(secret_name_problem(good), None, "{good}");
        }
        for bad in [
            "",
            "..",
            "a..b",
            "../x",
            "Token",
            "a b",
            "a/b",
            "github:github.com",
            "codehost:github:github.com",
            &"x".repeat(65),
        ] {
            assert!(secret_name_problem(bad).is_some(), "{bad}");
        }
    }
}
