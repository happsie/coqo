// SPDX-License-Identifier: Apache-2.0

//! `secrets/*`: tokens and keys in the OS keychain (issue #19, ADR 0037).
//!
//! The daemon keeps secrets in the OS keychain only (macOS Keychain, the
//! Secret Service on Linux), never in a file, and never logs them. These
//! routes take the **daemon token** only: an agent's session token never
//! reaches them. A client can store and delete a secret and ask whether one
//! is set, but **never read one back**: the daemon's own services (GitHub
//! sign-in, say) are the only readers.
//!
//! Keys are namespaced, `<namespace>:<name>` (`github:github.com`): the
//! namespace is lowercase ASCII letters, digits, `-` and `.`; the name is
//! printable ASCII without spaces. Both are at most 200 bytes together.
//!
//! - [`Status`] (`secrets/status`): which keychain the daemon uses, whether
//!   it is available, and which of the given keys are set.
//! - [`Set`] (`secrets/set`): store a value under a key.
//! - [`Delete`] (`secrets/delete`): delete a key's value.
//!
//! Errors: [`SECRETS_UNAVAILABLE`](super::codes::SECRETS_UNAVAILABLE) when
//! there is no keychain (no Secret Service on Linux; nothing is stored
//! anywhere else), [`SECRETS_LOCKED`](super::codes::SECRETS_LOCKED) when it
//! is locked or the user refused access,
//! [`INVALID_SECRET_KEY`](super::codes::INVALID_SECRET_KEY) and
//! [`SECRETS_FAILED`](super::codes::SECRETS_FAILED).

use serde::{Deserialize, Serialize};

use crate::method::Method;
use crate::secret::Secret;

/// `secrets/status`: the keychain, and whether each of `keys` is set.
/// Never returns a value.
#[derive(Debug)]
pub enum Status {}
impl Method for Status {
    const NAME: &'static str = "secrets/status";
    type Params = StatusParams;
    type Result = SecretsStatus;
}

/// `secrets/set`: store `value` under `key`, replacing what was there.
#[derive(Debug)]
pub enum Set {}
impl Method for Set {
    const NAME: &'static str = "secrets/set";
    type Params = SetParams;
    type Result = ();
}

/// `secrets/delete`: delete `key`'s value, if it has one.
#[derive(Debug)]
pub enum Delete {}
impl Method for Delete {
    const NAME: &'static str = "secrets/delete";
    type Params = KeyParams;
    type Result = DeleteResult;
}

/// Params of `secrets/status`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct StatusParams {
    /// The keys to check. Empty asks only about the keychain.
    #[serde(default)]
    pub keys: Vec<String>,
}

/// Result of `secrets/status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretsStatus {
    /// The keychain the daemon uses.
    pub backend: BackendStatus,
    /// The keys asked about, in the order asked. Empty when the keychain
    /// is not available.
    pub keys: Vec<KeyStatus>,
}

/// The keychain the daemon uses, and whether it works.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct BackendStatus {
    /// For people: "macOS Keychain", "Secret Service", "memory" (tests).
    pub name: String,
    /// Whether it answered.
    pub available: bool,
    /// Why not, and what to do about it, when it is not available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Whether a key is set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct KeyStatus {
    /// The key.
    pub key: String,
    /// Whether it has a value.
    pub set: bool,
}

/// Params of `secrets/set`. Its `Debug` never shows the value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SetParams {
    /// The key, `<namespace>:<name>`.
    pub key: String,
    /// The value. Must not be empty.
    pub value: Secret,
}

/// Params of `secrets/delete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct KeyParams {
    /// The key, `<namespace>:<name>`.
    pub key: String,
}

/// Result of `secrets/delete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DeleteResult {
    /// Whether there was a value to delete.
    pub deleted: bool,
}
