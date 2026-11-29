// SPDX-License-Identifier: Apache-2.0

//! `codehosts/*`: signing in to code hosts (issue #102, ADR 0038).
//!
//! A code host is a provider (`github`, the only one for now) and a host
//! (`github.com`, `ghe.example.com`). The daemon resolves a host's token
//! from Coqo's keychain, else the user's own `gh` login; the UI lists the
//! hosts with who is signed in and from where, and signs in or out. Tokens
//! never come back: a pasted one goes in with [`SetToken`], and that's it.
//!
//! Every route takes the daemon token only.
//!
//! - [`List`]: the providers and the hosts, each with its status.
//! - [`Add`] / [`Remove`]: an Enterprise host (github.com is always there).
//! - [`SignIn`]: start the OAuth device flow; the host's status shows the
//!   code until it ends. [`CancelSignIn`] stops it.
//! - [`SetToken`]: check a pasted personal access token and keep it.
//! - [`UseGh`]: use gh's login (forgets Coqo's own token for the host).
//! - [`SignOut`]: forget Coqo's token and stop using gh's for the host.
//!   gh's own login is never touched.
//! - [`Changes`]: something changed (a sign-in finished, say); list again.
//!
//! Errors: [`UNKNOWN_CODE_HOST`](super::codes::UNKNOWN_CODE_HOST),
//! [`INVALID_CODE_HOST`](super::codes::INVALID_CODE_HOST),
//! [`TOKEN_REJECTED`](super::codes::TOKEN_REJECTED),
//! [`DEVICE_FLOW_UNAVAILABLE`](super::codes::DEVICE_FLOW_UNAVAILABLE),
//! [`CODE_HOST_UNREACHABLE`](super::codes::CODE_HOST_UNREACHABLE),
//! [`GH_UNAVAILABLE`](super::codes::GH_UNAVAILABLE), and the `secrets/*`
//! codes when the keychain fails.

use serde::{Deserialize, Serialize};

use crate::method::{Method, Topic};
use crate::secret::Secret;

/// `codehosts/list`: the providers and every host with its status. Checks
/// a token with its host (who it belongs to, its scopes) when that is not
/// known yet.
#[derive(Debug)]
pub enum List {}
impl Method for List {
    const NAME: &'static str = "codehosts/list";
    type Params = ListParams;
    type Result = CodeHostsList;
}

/// `codehosts/add`: add a host by its address.
#[derive(Debug)]
pub enum Add {}
impl Method for Add {
    const NAME: &'static str = "codehosts/add";
    type Params = AddParams;
    type Result = HostStatus;
}

/// `codehosts/remove`: remove a host, and Coqo's token for it.
#[derive(Debug)]
pub enum Remove {}
impl Method for Remove {
    const NAME: &'static str = "codehosts/remove";
    type Params = HostParams;
    type Result = ();
}

/// `codehosts/signIn`: start the OAuth device flow. Answers with the code
/// to enter; the daemon waits for the approval and keeps the token.
#[derive(Debug)]
pub enum SignIn {}
impl Method for SignIn {
    const NAME: &'static str = "codehosts/signIn";
    type Params = HostParams;
    type Result = PendingSignIn;
}

/// `codehosts/cancelSignIn`: stop a device flow.
#[derive(Debug)]
pub enum CancelSignIn {}
impl Method for CancelSignIn {
    const NAME: &'static str = "codehosts/cancelSignIn";
    type Params = HostParams;
    type Result = HostStatus;
}

/// `codehosts/setToken`: check a pasted token with the host and keep it in
/// the keychain. A token the host refuses is
/// [`TOKEN_REJECTED`](super::codes::TOKEN_REJECTED) and is not kept.
#[derive(Debug)]
pub enum SetToken {}
impl Method for SetToken {
    const NAME: &'static str = "codehosts/setToken";
    type Params = SetTokenParams;
    type Result = HostStatus;
}

/// `codehosts/useGh`: use gh's login for the host, and forget Coqo's own
/// token for it.
#[derive(Debug)]
pub enum UseGh {}
impl Method for UseGh {
    const NAME: &'static str = "codehosts/useGh";
    type Params = HostParams;
    type Result = HostStatus;
}

/// `codehosts/signOut`: forget Coqo's token for the host and stop using
/// gh's. gh stays logged in.
#[derive(Debug)]
pub enum SignOut {}
impl Method for SignOut {
    const NAME: &'static str = "codehosts/signOut";
    type Params = HostParams;
    type Result = HostStatus;
}

/// `codehosts/changes`: hosts or sign-ins changed; list again. Live only.
#[derive(Debug)]
pub enum Changes {}
impl Topic for Changes {
    const NAME: &'static str = "codehosts/changes";
    type Params = ListParams;
    type Event = CodeHostsChanged;
}

/// Params of `codehosts/list` and `codehosts/changes`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ListParams {}

/// One event of `codehosts/changes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CodeHostsChanged {
    /// Goes up with each change.
    pub generation: u64,
}

/// Result of `codehosts/list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CodeHostsList {
    /// The providers a host can be added for.
    pub providers: Vec<ProviderInfo>,
    /// The hosts, github.com first.
    pub hosts: Vec<HostStatus>,
}

/// A code host provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    /// `github`.
    pub id: String,
    /// `GitHub`.
    pub name: String,
    /// What "Add host" asks for: `GitHub Enterprise Server address`.
    pub add_host_label: String,
}

/// Where a host's token comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum TokenOrigin {
    /// Coqo's own, in the OS keychain (device flow or a pasted token).
    Keychain,
    /// The user's GitHub CLI.
    Gh,
}

/// What the user's gh says about a host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum GhState {
    /// gh is not installed.
    Missing,
    /// gh is not logged in to the host.
    LoggedOut,
    /// gh is logged in to the host.
    LoggedIn,
    /// gh failed or took too long.
    Failed,
}

/// A host and who is signed in to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct HostStatus {
    /// `github`.
    pub provider: String,
    /// `GitHub`.
    pub provider_name: String,
    /// `github.com`, `ghe.example.com`.
    pub host: String,
    /// `https://github.com`.
    pub web_url: String,
    /// The REST API base.
    pub api_url: String,
    /// Where the token comes from now, if there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<TokenOrigin>,
    /// The signed-in user's login, once the token was checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The token's scopes, when the host tells (classic tokens and OAuth
    /// apps; not fine-grained tokens).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
    /// Scopes the PR Inbox needs that the token lacks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_scopes: Vec<String>,
    /// What is wrong, for people: the host refused the token, could not be
    /// reached, the keychain is unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// Whether gh's login is used when Coqo has no token of its own.
    pub use_gh: bool,
    /// What gh says about this host.
    pub gh: GhState,
    /// Whether the device flow can sign in here (an OAuth app's client id
    /// is configured for the host).
    pub device_flow: bool,
    /// A device flow waiting for the user's approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<PendingSignIn>,
    /// Why the last device flow failed (expired, denied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in_error: Option<String>,
    /// Whether it can be removed (github.com can't).
    pub removable: bool,
}

/// A device flow waiting for the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PendingSignIn {
    /// The code to enter, `ABCD-1234`.
    pub user_code: String,
    /// Where to enter it: `https://github.com/login/device`.
    pub verification_uri: String,
    /// When the code expires, in ms since the Unix epoch.
    pub expires_at_ms: u64,
}

/// Params naming a host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct HostParams {
    /// `github`.
    pub provider: String,
    /// `github.com`.
    pub host: String,
}

/// Params of `codehosts/add`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AddParams {
    /// `github`.
    pub provider: String,
    /// What the user typed: `ghe.example.com`, or a URL on it.
    pub address: String,
    /// The client id of an OAuth app registered on that host, for the
    /// device flow. Public, not a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_id: Option<String>,
}

/// Params of `codehosts/setToken`. Its `Debug` never shows the token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SetTokenParams {
    /// `github`.
    pub provider: String,
    /// `github.com`.
    pub host: String,
    /// The personal access token.
    pub token: Secret,
}
