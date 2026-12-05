// SPDX-License-Identifier: Apache-2.0

//! `mods/*`: the user's installed mods (ADR 0055, "UI ↔ coqod").
//!
//! The daemon owns the mods: it reads the lock (`<data>/mods/installed.toml`)
//! and each mod's `coqo-mod.toml`, records the user's consent, and runs the
//! mods that are on. Settings → Mods calls these routes; all take the
//! **daemon token** only, never a session token.
//!
//! - [`List`] (`mods/list`): every installed mod, with its state, problems,
//!   what it asks for and what it adds.
//! - [`Changes`] (`mods/changes`): the list or a state changed; list again.
//! - [`Inspect`] (`mods/inspect`): what installing a source would do,
//!   without installing or running anything.
//! - [`Install`] (`mods/install`): record a source in the lock, and turn it
//!   on when asked with the consent hash the user saw.
//! - [`Enable`] (`mods/enable`), [`Disable`] (`mods/disable`): turn a mod
//!   on (with the consent hash the user saw) or off.
//! - [`Remove`] (`mods/remove`): stop it and forget it, and delete its data
//!   unless kept.
//! - [`Restart`] (`mods/restart`): stop it and start it again, reading its
//!   manifest again; clears `crashed`.
//! - [`CheckUpdates`] (`mods/checkUpdates`): look at how far upstream has
//!   moved on from a mod's pin (or every git mod's), now. Changes nothing
//!   that is installed.
//! - [`UpdatePlan`] (`mods/updatePlan`): what updating a git mod to a
//!   commit (the upstream head by default) or rolling it back would change.
//!   Fetches; changes nothing installed.
//! - [`Update`] (`mods/update`), [`Rollback`] (`mods/rollback`): move the
//!   pin, with fresh consent when what the mod runs or may do changed. Only
//!   ever on the user's word: Coqo never updates a mod by itself.
//! - [`Log`] (`mods/log`): a mod's log lines, the last 2,000 first.
//! - [`View`] (`mods/view`): one of a mod's tabs or panes for a workspace:
//!   its state and tree, the current one first.
//! - [`Event`] (`mods/event`): a click, submit or change in a view, for
//!   the mod; the answer may carry an action.
//! - [`RunCommand`] (`mods/runCommand`): run a mod's palette command; the
//!   answer may carry an action.
//! - [`SetSecretSetting`] (`mods/setSecretSetting`),
//!   [`ClearSecretSetting`] (`mods/clearSecretSetting`): a mod's `secret`
//!   setting into or out of the OS keychain. Nothing reads it back. A
//!   mod's other settings are written with `settings/set` under the key
//!   `mods."<id>".<key>`.
//! - [`StatusItems`] (`mods/statusItems`): what every running mod's status
//!   items show now, then each change.
//! - [`Proposals`] (`mods/proposals`), [`Proposal`] (`mods/proposal`),
//!   [`ResolveProposal`] (`mods/resolveProposal`): the edits mods proposed
//!   (`edits.propose`, #939), each file's current and proposed text, and
//!   the user's Accept or Reject.
//!
//! Errors: [`MOD_UNKNOWN`](super::codes::MOD_UNKNOWN),
//! [`MOD_INVALID`](super::codes::MOD_INVALID) (with [`ModProblems`] as
//! `data` when the manifest has errors),
//! [`MOD_CONSENT_MISMATCH`](super::codes::MOD_CONSENT_MISMATCH),
//! [`MOD_EXISTS`](super::codes::MOD_EXISTS),
//! [`MOD_REPOSITORY_CHANGED`](super::codes::MOD_REPOSITORY_CHANGED).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::method::{Method, Topic};
use crate::methods::workspace::{RootId, WorkspaceId};
use crate::modview::Tone;
use crate::modwire::{ActionResult, LogLevel, ViewEventParams, ViewKind};
use crate::secret::Secret;

/// `mods/list`: every installed mod.
#[derive(Debug)]
pub enum List {}
impl Method for List {
    const NAME: &'static str = "mods/list";
    type Params = ListParams;
    type Result = ModsList;
}

/// `mods/search`: the GitHub repositories with the topic `coqo-mods` that
/// match the text, for Settings → Mods → Browse (ADR 0055, "Browsing mods
/// on GitHub"). Discovery only: installing a result goes through
/// `mods/inspect` and `mods/install` like any git source.
#[derive(Debug)]
pub enum Search {}
impl Method for Search {
    const NAME: &'static str = "mods/search";
    type Params = SearchParams;
    type Result = ModSearchResults;
}

/// `mods/changes`: `{ generation }` whenever the list or any mod's state
/// changed; list again. Live only.
#[derive(Debug)]
pub enum Changes {}
impl Topic for Changes {
    const NAME: &'static str = "mods/changes";
    type Params = ListParams;
    type Event = ModsChanged;
}

/// `mods/inspect`: what installing `source` would do: its manifest, its
/// problems, what it asks for and its consent hash. Fetches a git source;
/// extracts and runs nothing.
#[derive(Debug)]
pub enum Inspect {}
impl Method for Inspect {
    const NAME: &'static str = "mods/inspect";
    type Params = InspectParams;
    type Result = ModPlan;
}

/// `mods/install`: record `source` in the lock (a local folder is run in
/// place), and turn it on when `enable` and `consentSha256` matches.
/// Nothing is installed when it doesn't.
#[derive(Debug)]
pub enum Install {}
impl Method for Install {
    const NAME: &'static str = "mods/install";
    type Params = InstallParams;
    type Result = ModInfo;
}

/// `mods/enable`: turn a mod on. `consentSha256` is the hash the consent
/// dialog showed; if the manifest changed since,
/// [`MOD_CONSENT_MISMATCH`](super::codes::MOD_CONSENT_MISMATCH) and the
/// dialog reloads.
#[derive(Debug)]
pub enum Enable {}
impl Method for Enable {
    const NAME: &'static str = "mods/enable";
    type Params = EnableParams;
    type Result = ModInfo;
}

/// `mods/disable`: turn a mod off and stop it. Its grant is kept.
#[derive(Debug)]
pub enum Disable {}
impl Method for Disable {
    const NAME: &'static str = "mods/disable";
    type Params = IdParams;
    type Result = ModInfo;
}

/// `mods/remove`: stop a mod, delete its store folders and its lock entry,
/// and unless `keepData` its data folder, its settings (`[mods."<id>"]` in
/// the user's `settings.toml`) and its secret settings in the keychain.
#[derive(Debug)]
pub enum Remove {}
impl Method for Remove {
    const NAME: &'static str = "mods/remove";
    type Params = RemoveParams;
    type Result = ();
}

/// `mods/setSecretSetting`: put a value for one of a mod's `secret`
/// settings into the OS keychain (`mod-setting.<id>:<key>`), replacing one
/// there. The running mod gets `settings/changed`. No method reads it back:
/// `mods/list` only says whether it is set.
#[derive(Debug)]
pub enum SetSecretSetting {}
impl Method for SetSecretSetting {
    const NAME: &'static str = "mods/setSecretSetting";
    type Params = SecretSettingParams;
    type Result = SecretSettingResult;
}

/// `mods/clearSecretSetting`: remove one of a mod's `secret` settings from
/// the keychain. The running mod gets `settings/changed`.
#[derive(Debug)]
pub enum ClearSecretSetting {}
impl Method for ClearSecretSetting {
    const NAME: &'static str = "mods/clearSecretSetting";
    type Params = SettingKeyParams;
    type Result = SecretSettingResult;
}

/// `mods/restart`: stop a mod and start it again. Its manifest is read
/// again first (a local mod's may have changed), and a `crashed` or
/// `failed` mod gets a fresh start. A mod that is off stays off.
#[derive(Debug)]
pub enum Restart {}
impl Method for Restart {
    const NAME: &'static str = "mods/restart";
    type Params = IdParams;
    type Result = ModInfo;
}

/// `mods/checkUpdates`: fetch the tracked ref of one git mod (or of every
/// one) into the bare clone and count the commits the pin is behind. The
/// answer is the list, whose `upstream` fields carry the findings. It runs
/// whatever `mods.check_for_updates` says (that setting only turns the timed
/// checks off), and never updates anything.
#[derive(Debug)]
pub enum CheckUpdates {}
impl Method for CheckUpdates {
    const NAME: &'static str = "mods/checkUpdates";
    type Params = CheckUpdatesParams;
    type Result = ModsList;
}

/// `mods/updatePlan`: what updating a git mod would change (ADR 0055,
/// "Update"): the commit, the diffs of what it runs and may do, what it
/// adds and drops, the repository check and the warnings, and the consent
/// hash to send when `needsConsent`. Without `commit`, the commit the
/// upstream check offers (it checks first when it has no finding for the
/// pin). With the previous pin's commit, the plan of a roll back. Fetches
/// into the bare clone; changes nothing installed.
/// [`MOD_REPOSITORY_CHANGED`](super::codes::MOD_REPOSITORY_CHANGED) when a
/// github.com `owner/repo` now names another repository.
#[derive(Debug)]
pub enum UpdatePlan {}
impl Method for UpdatePlan {
    const NAME: &'static str = "mods/updatePlan";
    type Params = UpdatePlanParams;
    type Result = ModUpdatePlan;
}

/// `mods/update`: pin a git mod to `commit`, keep the pin it had as the
/// previous one, and restart it on the new folder. When the plan said
/// `needsConsent`, `consentSha256` must be the plan's; a different one, or
/// none, is [`MOD_CONSENT_MISMATCH`](super::codes::MOD_CONSENT_MISMATCH)
/// and nothing changes.
#[derive(Debug)]
pub enum Update {}
impl Method for Update {
    const NAME: &'static str = "mods/update";
    type Params = UpdateParams;
    type Result = ModInfo;
}

/// `mods/rollback`: swap a git mod's pin with its previous one and restart
/// it. It needs `consentSha256` only when the previous commit's consent
/// hash isn't the one the user agreed to now.
#[derive(Debug)]
pub enum Rollback {}
impl Method for Rollback {
    const NAME: &'static str = "mods/rollback";
    type Params = RollbackParams;
    type Result = ModInfo;
}

/// Params of `mods/updatePlan`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdatePlanParams {
    /// The mod.
    pub id: String,
    /// The commit to go to, 40 hex digits; the upstream head (or the
    /// highest newer tag's commit) when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// Params of `mods/update`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateParams {
    /// The mod.
    pub id: String,
    /// The commit the plan showed, 40 hex digits.
    pub commit: String,
    /// The plan's consent hash, when it said `needsConsent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent_sha256: Option<String>,
}

/// Params of `mods/rollback`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RollbackParams {
    /// The mod.
    pub id: String,
    /// The roll back plan's consent hash, when it said `needsConsent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent_sha256: Option<String>,
}

/// Result of `mods/updatePlan`: what an update (or a roll back) changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModUpdatePlan {
    /// The mod.
    pub id: String,
    /// The pin it has.
    pub from: ModPin,
    /// The commit it would be pinned to, with its date and subject.
    pub to: ModPin,
    /// The branch or tag it would track: a newer tag replaces the one it
    /// tracked.
    pub track: String,
    /// This is the plan of `mods/rollback`: `to` is the previous pin.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rollback: bool,
    /// The version the manifest says now.
    pub version_from: String,
    /// The version the new manifest says; none when it has errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_to: Option<String>,
    /// The new manifest's name; none when it has errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Commits from `from` to `to` (in the mod's folder when it has one);
    /// none when `to` doesn't contain `from` (a roll back, history
    /// rewritten).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commits: Option<u32>,
    /// The command it runs, when it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_changed: Option<ModRunChange>,
    /// Permissions added and removed.
    #[serde(default)]
    pub permissions_diff: ModPermissionsDiff,
    /// Tools for agents added, removed and changed.
    #[serde(default)]
    pub tools_diff: ModToolsDiff,
    /// Tabs, panes, commands and status items added and removed.
    #[serde(default)]
    pub contributions_diff: ModContributionsDiff,
    /// What it runs or may do (the consent hash) differs from what the user
    /// agreed to: `mods/update` needs `consent.consentSha256`. False for a
    /// mod the user never agreed to (it is off; turning it on asks).
    pub needs_consent: bool,
    /// The new manifest's consent content and hash, for the dialog; none
    /// when it has errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent: Option<ModConsent>,
    /// Whether github.com still names the repository it was installed from.
    pub repository_check: RepositoryCheck,
    /// Things to look at first: the installed tag moved, history rewritten,
    /// the repository couldn't be checked, a step back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The host's compare page from `from` to `to`, when the host's kind is
    /// known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_url: Option<String>,
    /// `a1b2c3d..9f8e7d6`, for a host without a compare page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    /// The new manifest's problems. With an error, the update is refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ModProblem>,
}

/// The command a mod runs, before and after.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModRunChange {
    /// What it runs now.
    pub from: Vec<String>,
    /// What it would run.
    pub to: Vec<String>,
}

/// Items of a list added and removed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModListDiff {
    /// In the new manifest only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    /// In the current manifest only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

impl ModListDiff {
    /// Nothing added or removed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

/// Permissions added and removed by an update.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModPermissionsDiff {
    /// What it asks Coqo for (permission ids).
    #[serde(default)]
    pub coqo: ModListDiff,
    /// Network hosts it says it uses.
    #[serde(default)]
    pub network: ModListDiff,
    /// Programs it says it starts.
    #[serde(default)]
    pub processes: ModListDiff,
    /// Files it says it uses.
    #[serde(default)]
    pub files: ModListDiff,
}

impl ModPermissionsDiff {
    /// Nothing added or removed.
    pub fn is_empty(&self) -> bool {
        self.coqo.is_empty()
            && self.network.is_empty()
            && self.processes.is_empty()
            && self.files.is_empty()
    }
}

/// Tools for agents added, removed and changed by an update.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModToolsDiff {
    /// New tools.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<ModTool>,
    /// Tools it drops.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<ModTool>,
    /// Tools whose description or input schema changed, as they would be.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<ModTool>,
}

impl ModToolsDiff {
    /// Nothing added, removed or changed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

/// What an update adds to Coqo and takes away (no consent needed).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModContributionsDiff {
    /// Tabs, panes, commands and status items the new manifest adds.
    #[serde(default)]
    pub added: ModContributions,
    /// Those it no longer has.
    #[serde(default)]
    pub removed: ModContributions,
}

/// Whether a github.com repository is still the one a mod was installed
/// from (ADR 0055, "Repository identity").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum RepositoryCheck {
    /// github.com gave the id recorded at install.
    Same,
    /// github.com didn't answer (a private repository, rate limits): not
    /// checked.
    Unchecked,
    /// Nothing to check: not a github.com repository, no id was recorded
    /// and none could be, or a roll back to a commit installed before.
    None,
}

/// Params of `mods/checkUpdates`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CheckUpdatesParams {
    /// The mod; every git mod when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

/// `mods/log`: a mod's log, the lines kept (the last 2,000) first, then
/// each new one. Its stderr, what it wrote on stdout that isn't JSON-RPC,
/// its `log` notifications and what Coqo says about it (started, exited,
/// restarting). Kept while the daemon runs, across restarts.
#[derive(Debug)]
pub enum Log {}
impl Topic for Log {
    const NAME: &'static str = "mods/log";
    type Params = IdParams;
    type Event = ModLogLine;
}

/// `mods/view`: one of a mod's tabs or panes, shown for a workspace. The
/// first event is the view's current state; then each change, at most one
/// per 50 ms. Every subscriber to the same mod, view, kind, workspace and
/// params shares one instance: the mod hears `view/open` for the first and
/// `view/close` after the last. A `view` that isn't one of the manifest's
/// tabs or panes of that `kind` is refused with `INVALID_PARAMS`; a mod
/// that isn't installed is the state `missing`, not an error.
#[derive(Debug)]
pub enum View {}
impl Topic for View {
    const NAME: &'static str = "mods/view";
    type Params = ViewParams;
    type Event = ViewUpdate;
}

/// `mods/event`: what the user did in a view instance, for the mod (as
/// `view/event`, 10 s). The answer's action is the window's to perform.
/// `MOD_NOT_RUNNING` when the mod isn't running, `MOD_TIMEOUT` when it
/// doesn't answer, `INVALID_PARAMS` for an instance that is closed or an id
/// over 256 bytes.
#[derive(Debug)]
pub enum Event {}
impl Method for Event {
    const NAME: &'static str = "mods/event";
    type Params = ViewEventParams;
    type Result = ActionResult;
}

/// `mods/runCommand`: run one of a mod's palette commands (as
/// `command/run`, 30 s). The answer's action is the window's to perform.
/// `MOD_UNKNOWN` for a mod that isn't installed, `INVALID_PARAMS` for a
/// command its manifest doesn't have, `MOD_NOT_RUNNING`, `MOD_TIMEOUT`.
#[derive(Debug)]
pub enum RunCommand {}
impl Method for RunCommand {
    const NAME: &'static str = "mods/runCommand";
    type Params = RunCommandParams;
    type Result = ActionResult;
}

/// `mods/statusItems`: what the running mods' status items show (their
/// `status/set`), all of them in each event: the current set first, then
/// each change, at most one per 50 ms. An item a mod hasn't set, or set to
/// `""`, isn't in the set; a mod's items leave it when its process goes.
#[derive(Debug)]
pub enum StatusItems {}
impl Topic for StatusItems {
    const NAME: &'static str = "mods/statusItems";
    type Params = ListParams;
    type Event = ModStatusItems;
}

/// An event of `mods/statusItems`: every status item that shows something.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModStatusItems {
    /// By mod, then item.
    pub items: Vec<ModStatusContent>,
}

/// What one status item shows, as its mod last set it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModStatusContent {
    /// The mod's id.
    #[serde(rename = "mod")]
    pub mod_id: String,
    /// The item's id in its manifest.
    pub item: String,
    /// One line, 1 to 60 characters; empty only for a workspace's "hidden".
    pub text: String,
    /// Its colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    /// An icon name (coqo-ui's `Icon`, kebab-case).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Details shown on hover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    /// What a click does: an action of the view tree's, read by the UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, schemars(with = "Option<crate::modview::ViewAction>"))]
    pub on_click: Option<Value>,
    /// Set: for this workspace's windows only, and it wins there over the
    /// item's global value. An empty `text` then means "hidden in this
    /// workspace" (a global value exists, or may later). Unset: global.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

/// Params of `mods/view`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ViewParams {
    /// The mod's id.
    #[serde(rename = "mod")]
    pub mod_id: String,
    /// The tab's or pane's id in its manifest.
    pub view: String,
    /// Whether it is a tab or a pane.
    pub kind: ViewKind,
    /// The workspace it shows.
    pub workspace: String,
    /// A tab's params (`open_tab`'s); `null` if none. Part of what makes an
    /// instance: the same tab with other params is another instance.
    #[serde(default)]
    pub params: Value,
}

/// A view's state, in `mods/view`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ViewState {
    /// The mod is starting, or hasn't drawn the view yet.
    Loading,
    /// Drawn: `tree` is the view.
    Ready,
    /// The mod is turned off.
    Off,
    /// The mod exited without being asked to.
    Stopped,
    /// The mod crashed too often; `message` has its last stderr lines.
    Crashed,
    /// The mod can't start (`message` says why), or the view's tree was too
    /// large to show.
    Failed,
    /// The mod needs the user's consent again.
    NeedsConsent,
    /// No mod with this id is installed.
    Missing,
}

/// An event of `mods/view`: the instance's whole current state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ViewUpdate {
    /// The instance, for `mods/event`.
    pub instance: u64,
    /// How the view is.
    pub state: ViewState,
    /// The view tree, when `ready` (ADR 0055, "The view tree"). Parse it
    /// with `coqo_protocol::modview::parse_tree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<Value>,
    /// The title the mod last rendered (a tab's); the manifest's until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Why, for `crashed`, `failed` and `needs_consent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Params of `mods/runCommand`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunCommandParams {
    /// The mod's id.
    #[serde(rename = "mod")]
    pub mod_id: String,
    /// The command's id in its manifest.
    pub command: String,
    /// The workspace of the window it runs in, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

/// One line of a mod's log (`mods/log`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModLogLine {
    /// When, in milliseconds since the Unix epoch.
    pub time_ms: u64,
    /// Where it came from.
    pub source: ModLogSource,
    /// Its level: a `log` notification's, or Coqo's own. None for stderr
    /// and stdout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<LogLevel>,
    /// The text, at most 8 KiB.
    pub text: String,
    /// The line was longer than 8 KiB and was cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// Where a [`ModLogLine`] came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ModLogSource {
    /// Coqo, about the mod: started, exited, restarting, a protocol
    /// violation.
    Coqo,
    /// The mod's stderr.
    Stderr,
    /// A line the mod wrote on stdout that isn't a JSON-RPC message (a
    /// stray `console.log`); shown as `stdout: …`.
    Stdout,
    /// The mod's `log` notification.
    Mod,
}

/// Params of `mods/list` and `mods/changes`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ListParams {}

/// One event of `mods/changes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ModsChanged {
    /// Goes up with each change.
    pub generation: u64,
}

/// Result of `mods/list`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModsList {
    /// Every installed mod, in install order. Empty while the lock is
    /// broken.
    pub mods: Vec<ModInfo>,
    /// Set when the lock (`installed.toml`) can't be read or doesn't parse:
    /// what is wrong with it. No mod starts, and nothing can be installed
    /// or changed, until it is fixed by hand or deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_problem: Option<String>,
}

/// Where a mod comes from: `{ "git": { url, ref?, subdir? } }` or
/// `{ "local": { path } }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum ModSource {
    /// A git repository the user's `git` can fetch.
    Git(GitSource),
    /// A local folder, run in place and unpinned (development).
    Local(LocalSource),
}

/// A git source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct GitSource {
    /// The repository's URL.
    pub url: String,
    /// The branch or tag to follow; the remote's default branch when not
    /// given.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// The mod's folder in the repository, when not its root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
}

/// A local folder source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct LocalSource {
    /// The folder with `coqo-mod.toml`, absolute.
    pub path: String,
}

/// An installed mod.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModInfo {
    /// Its id, `acme.deploys`.
    pub id: String,
    /// Its name; the id when the manifest can't be read.
    pub name: String,
    /// Its version, as the manifest says; empty when it can't be read.
    pub version: String,
    /// One line about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Who made it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// Its `https` home page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// Where it comes from. For git, `ref` is the branch or tag it tracks.
    pub source: ModSource,
    /// The commit it is pinned to; none for a local folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<ModPin>,
    /// The pin before the last update, which `mods/rollback` goes back to;
    /// `committedAt` is empty when the lock doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<ModPin>,
    /// What the last upstream check found; none for a local folder, and
    /// until one ran.
    #[serde(default)]
    pub upstream: Option<ModUpstream>,
    /// Its state.
    pub state: ModState,
    /// Why, for `failed` and `crashed` (the reason, the last stderr lines)
    /// and `needs_consent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Its manifest's problems: errors (it is `failed`) and warnings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<ModProblem>,
    /// What it runs and asks for, for the consent dialog; none when the
    /// manifest has errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent: Option<ModConsent>,
    /// What it adds to Coqo.
    #[serde(default)]
    pub contributions: ModContributions,
    /// Its process was started by an agent's `mod_restart`, so it runs
    /// without its secrets (secret settings, its own keychain entries)
    /// until the user starts it (#1019).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secrets_withheld: bool,
}

/// A git mod's pin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModPin {
    /// The commit, 40 hex digits.
    pub commit: String,
    /// When it was made (RFC 3339).
    pub committed_at: String,
    /// Its message's first line; given by `mods/inspect`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
}

/// What the upstream check found about a git mod's pin (#932).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModUpstream {
    /// The branch or tag the mod tracks (`main`, `v1.0.0`).
    pub track: String,
    /// The commit an update would move the pin to: the branch's head, or
    /// the highest newer tag's. None when the repository wasn't reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// When `head` was committed (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_date: Option<String>,
    /// Commits from the pin to `head` (in the mod's folder when it has
    /// one); none when `head` doesn't contain the pin, or on a problem.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind: Option<u32>,
    /// The highest SemVer tag, when a tag is tracked and a higher one
    /// exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_tag: Option<String>,
    /// Something to look at: the pin is no longer in the branch, or the
    /// installed tag now points at another commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// When it was checked (RFC 3339).
    pub checked_at: String,
    /// The host's page for the change from the pin to `head`, when the
    /// host's kind is known (GitHub, GitLab, Gitea and Forgejo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_url: Option<String>,
    /// `a1b2c3d..9f8e7d6`: the pin and `head`, shown with a copy button
    /// when there is no `compareUrl`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    /// Why the check couldn't finish (offline, sign-in, the ref is gone).
    /// Never a state of the mod.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The commit the pin was at when this was found; `head` and `behind`
    /// are relative to it.
    pub pin: String,
}

/// A mod's state (ADR 0055, "The mod model in coqod").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ModState {
    /// Turned off.
    Off,
    /// On, and starting.
    Starting,
    /// Running.
    Running,
    /// Exited cleanly without being asked to.
    Stopped,
    /// Crashed too often in a row; down until the user restarts it.
    Crashed,
    /// Can't start: a bad manifest, a missing program, a failed handshake.
    Failed,
    /// What it runs or may do changed since the user agreed: not started
    /// until they agree again.
    NeedsConsent,
}

/// How bad a [`ModProblem`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum ProblemSeverity {
    /// The mod can't load.
    Error,
    /// Listed; the mod still loads.
    Warning,
}

/// A problem with a mod's manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModProblem {
    /// How bad.
    pub severity: ProblemSeverity,
    /// Where, as the manifest spells it: `id`, `tabs[1].title`; empty for
    /// the whole file.
    pub field: String,
    /// What is wrong, for people.
    pub message: String,
}

/// `data` of a [`MOD_INVALID`](super::codes::MOD_INVALID) error about a
/// manifest: every problem.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModProblems {
    /// Every problem, errors and warnings.
    pub problems: Vec<ModProblem>,
}

/// What the consent dialog shows, and the hash "Turn on" sends back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModConsent {
    /// What runs, verbatim (the manifest's `run`).
    pub run: Vec<String>,
    /// The folder it runs in.
    pub folder: String,
    /// What it asks Coqo for: permission ids (`git.read`,
    /// `workspace.write`), in the manifest's order.
    pub coqo: Vec<String>,
    /// Network hosts it says it uses (declared, not enforced).
    #[serde(default)]
    pub network: Vec<String>,
    /// Programs it says it starts (declared, not enforced).
    #[serde(default)]
    pub processes: Vec<String>,
    /// Files it says it uses (declared, not enforced).
    #[serde(default)]
    pub files: Vec<String>,
    /// Its tools for agents.
    #[serde(default)]
    pub tools: Vec<ModTool>,
    /// The consent hash of all the above (with the `api`).
    pub consent_sha256: String,
    /// Whether the user agreed to exactly this hash.
    pub granted: bool,
}

/// A tool for agents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModTool {
    /// Its name in the mod (`recent_deploys`).
    pub name: String,
    /// What it does, for agents and for the consent dialog.
    pub description: String,
    /// Its input's JSON Schema.
    pub input_schema: Value,
}

/// What a mod adds to Coqo.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModContributions {
    /// Its tabs.
    #[serde(default)]
    pub tabs: Vec<ModTab>,
    /// Its side menu panes.
    #[serde(default)]
    pub panes: Vec<ModPane>,
    /// Its palette commands.
    #[serde(default)]
    pub commands: Vec<ModCommand>,
    /// Its status bar items.
    #[serde(default)]
    pub status_items: Vec<ModStatusItem>,
    /// Its own settings (ADR 0055, "Mod settings"), in the manifest's
    /// order. In `mods/list`, with whether each is set and its value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<ModSetting>,
}

/// What kind of value a mod's setting holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ModSettingType {
    /// Text: a text field.
    String,
    /// Text kept in the OS keychain; never shown, never sent back.
    Secret,
    /// `true` or `false`: a switch.
    Boolean,
    /// A number: a text field.
    Number,
    /// One of `options`: a choice.
    Select,
}

/// One of a mod's settings, as its manifest declares it, and in `mods/list`
/// its state. A secret's value is never here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModSetting {
    /// Its key in the mod (`host`).
    pub key: String,
    /// Its title.
    pub title: String,
    /// One line about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// What it holds.
    #[serde(rename = "type")]
    pub kind: ModSettingType,
    /// Its value when the user set none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// A `select`'s choices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// Shown in an empty field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// The mod needs a value.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// A `string`'s whole value must match this regular expression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// A `string`'s value must be an `https` URL.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub https: bool,
    /// A `number`'s lowest value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    /// A `number`'s highest value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// A `number` must be whole.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub integer: bool,
    /// `mods/list` only: the user set it (a secret: it is in the keychain).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub set: bool,
    /// `mods/list` only: the user's value of a setting that isn't a secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// `mods/list` only: it is required and has no value, so the mod's card
    /// says "Needs setup".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
}

/// A mod's tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModTab {
    /// Its id in the mod.
    pub id: String,
    /// Its title.
    pub title: String,
    /// An icon name (coqo-ui's `Icon`, kebab-case).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// A mod's side menu pane.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModPane {
    /// Its id in the mod.
    pub id: String,
    /// Its title.
    pub title: String,
    /// 0–899; the UI registers it at `100 + order`.
    pub order: u32,
    /// An icon name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// A mod's palette command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModCommand {
    /// Its id in the mod.
    pub id: String,
    /// Its title in the palette.
    pub title: String,
    /// A tab of the mod it opens without asking the mod.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
}

/// A mod's status bar item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModStatusItem {
    /// Its id in the mod.
    pub id: String,
    /// Which end of the status bar.
    pub side: StatusSide,
    /// 0–899; the UI registers it at `100 + order`.
    pub order: u32,
}

/// Which end of the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum StatusSide {
    /// The start (left).
    Start,
    /// The end (right).
    End,
}

/// Params of `mods/search`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SearchParams {
    /// What the user typed; cut at 100 characters. GitHub qualifiers
    /// (`user:acme`) are the user's to write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The page, from 1 (30 results a page). Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
}

/// Result of `mods/search`. Rate limits are an answer, not an error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModSearchResults {
    /// The page's repositories, most stars first. Empty when rate limited.
    pub results: Vec<ModSearchHit>,
    /// How many repositories match in all (GitHub lists the first 1,000).
    pub total: u64,
    /// Whether the search used a signed-in GitHub account (else it was
    /// anonymous, with a smaller limit).
    pub authenticated: bool,
    /// GitHub's search limit was reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limited: Option<ModSearchRateLimited>,
}

/// When GitHub's search limit lifts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModSearchRateLimited {
    /// Milliseconds since the Unix epoch.
    pub reset_at: i64,
}

/// One repository of `mods/search`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModSearchHit {
    /// `owner/name`.
    pub full_name: String,
    /// Its description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its stars.
    pub stars: u64,
    /// When it was last pushed to (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_at: Option<String>,
    /// Its page on GitHub.
    pub html_url: String,
    /// Its default branch.
    pub default_branch: String,
    /// Whether it is archived.
    pub archived: bool,
    /// The installed mod that comes from this repository, when one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<ModSearchInstalled>,
}

/// An installed mod a search result is the source of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModSearchInstalled {
    /// The mod's id.
    pub id: String,
    /// The commit it is pinned to.
    pub commit: String,
}

/// Params of `mods/inspect`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InspectParams {
    /// What to inspect.
    pub source: ModSource,
}

/// Result of `mods/inspect`: what installing would do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModPlan {
    /// The source, as resolved (a local path made absolute and canonical).
    pub source: ModSource,
    /// The commit a git source resolved to; none for a local folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<ModPin>,
    /// The manifest's id, when it has a valid one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The manifest's name, when it has no errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The manifest's version, when it has no errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// One line about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Who made it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    /// Its home page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    /// The manifest's problems. With an error, it can't be installed.
    #[serde(default)]
    pub problems: Vec<ModProblem>,
    /// What it runs and asks for, and the hash to install it with; none
    /// when the manifest has errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent: Option<ModConsent>,
    /// What it adds.
    #[serde(default)]
    pub contributions: ModContributions,
    /// Whether a mod with this id is installed already (installing would
    /// fail with [`MOD_EXISTS`](super::codes::MOD_EXISTS)).
    pub installed: bool,
    /// Data a removed mod with this id left (its settings, keychain
    /// entries and `mod-data`), and what installing does with it (#1018);
    /// none when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_data: Option<ModKeptData>,
}

/// Data a removed mod left under the id a plan installs, and whether the
/// install keeps it: only for the source it came from (#1018).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModKeptData {
    /// The source that left it: a repository (`github.com/acme/coqo-jira`)
    /// or a folder; none when Coqo didn't record it (a removal before
    /// #1018).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// `true`: the same source, which gets its data back. `false`: the
    /// data is deleted before the install.
    pub same: bool,
}

/// Params of `mods/install`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InstallParams {
    /// What to install.
    pub source: ModSource,
    /// Turn it on too.
    #[serde(default)]
    pub enable: bool,
    /// The consent hash the dialog showed; required with `enable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent_sha256: Option<String>,
    /// For a git source: the commit `mods/inspect` showed, 40 hex digits.
    /// That commit is installed even when the ref moved since. Without it,
    /// the ref is resolved again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// Params of `mods/enable`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct EnableParams {
    /// The mod.
    pub id: String,
    /// The consent hash the dialog showed.
    pub consent_sha256: String,
}

/// Params of `mods/disable`, `mods/restart` and `mods/log`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct IdParams {
    /// The mod.
    pub id: String,
}

/// Params of `mods/setSecretSetting`. The value is a [`Secret`]: never
/// logged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretSettingParams {
    /// The mod.
    pub id: String,
    /// The setting's key; a `secret` setting of its manifest.
    pub key: String,
    /// The value, not empty.
    pub value: Secret,
}

/// Params of `mods/clearSecretSetting`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SettingKeyParams {
    /// The mod.
    pub id: String,
    /// The setting's key; a `secret` setting of its manifest.
    pub key: String,
}

/// Result of `mods/setSecretSetting` and `mods/clearSecretSetting`: never
/// the value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretSettingResult {
    /// Whether a value is in the keychain now.
    pub set: bool,
}

/// Params of `mods/remove`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RemoveParams {
    /// The mod.
    pub id: String,
    /// Keep its data folder (`<data>/mod-data/<id>/`), its settings and
    /// its secret settings in the keychain.
    #[serde(default)]
    pub keep_data: bool,
}

/// `mods/proposals`: the edits mods proposed that wait for the user
/// (`edits.propose`), oldest first. The first event is the current list;
/// then the whole list again after each change. A proposal leaves it when
/// it is accepted, rejected, found stale or withdrawn: `mods/proposal`
/// then says which.
#[derive(Debug)]
pub enum Proposals {}
impl Topic for Proposals {
    const NAME: &'static str = "mods/proposals";
    type Params = ListParams;
    type Event = ModProposals;
}

/// `mods/proposal`: one proposal, with each file's text as it is now (an
/// open buffer's, unsaved edits included) and as proposed, while it is
/// open. A resolved one comes without the texts, with its outcome; one
/// Coqo doesn't know (the daemon restarted since) is `NOT_FOUND`.
#[derive(Debug)]
pub enum Proposal {}
impl Method for Proposal {
    const NAME: &'static str = "mods/proposal";
    type Params = ProposalParams;
    type Result = ProposalDetail;
}

/// `mods/resolveProposal`: the user's Accept or Reject. Accept writes every
/// file as the mod's change (an open buffer gets it as a revertible change
/// and is saved; a deleted file goes to the trash), or nothing at all: a
/// file that changed since the proposal, or has unsaved edits in an
/// editor, makes the whole proposal `stale`, and the answer marks those
/// files. Reject writes nothing. Either way the mod hears `edit/resolved`.
/// A proposal resolved already is answered as it is.
#[derive(Debug)]
pub enum ResolveProposal {}
impl Method for ResolveProposal {
    const NAME: &'static str = "mods/resolveProposal";
    type Params = ResolveProposalParams;
    type Result = ProposalDetail;
}

/// A proposal's id: `p-` and 16 hex digits, unique across daemon restarts.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct ProposalId(pub String);

impl std::fmt::Display for ProposalId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a proposal is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    /// Waiting for the user.
    Open,
    /// The user accepted it: every file was written.
    Accepted,
    /// The user rejected it: nothing was written.
    Rejected,
    /// A file changed since the proposal (or had unsaved edits) when the
    /// user accepted it: nothing was written.
    Stale,
    /// The mod withdrew it, or was turned off or removed.
    Withdrawn,
}

/// Params of `mods/proposals`' event.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModProposals {
    /// The open proposals, oldest first.
    pub proposals: Vec<ModProposal>,
}

/// A proposed edit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModProposal {
    /// Its id.
    pub id: ProposalId,
    /// The proposing mod's id.
    #[serde(rename = "mod")]
    pub mod_id: String,
    /// The mod's name, as the daemon knows it (its id otherwise).
    pub mod_name: String,
    /// The workspace of its files.
    pub workspace: WorkspaceId,
    /// What it does, one line, in the mod's words.
    pub title: String,
    /// Where it is.
    pub status: ProposalStatus,
    /// Its files, in the mod's order.
    pub files: Vec<ProposalFile>,
}

/// A file of a proposal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProposalFile {
    /// Its root.
    pub root: RootId,
    /// `/`-separated, relative to the root.
    pub path: String,
    /// The proposal deletes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delete: bool,
    /// The file doesn't exist yet: the proposal creates it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub create: bool,
    /// It changed since the proposal (or has unsaved edits in an editor):
    /// why a stale proposal wasn't written, or, in `mods/proposal`'s
    /// answer for an open one, why accepting it now would be refused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changed: bool,
}

/// Params of `mods/proposal`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProposalParams {
    /// The proposal.
    pub proposal: ProposalId,
}

/// Params of `mods/resolveProposal`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ResolveProposalParams {
    /// The proposal.
    pub proposal: ProposalId,
    /// Accept (write it) or reject (drop it).
    pub accept: bool,
}

/// Result of `mods/proposal` and `mods/resolveProposal`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProposalDetail {
    /// The proposal, its status and files.
    pub proposal: ModProposal,
    /// Each file's texts, in the order of `proposal.files`, while it is
    /// open; empty once it is resolved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<ProposalTexts>,
}

/// A proposed file's text now and as proposed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProposalTexts {
    /// The text now (an open buffer's, unsaved edits included); absent
    /// for a file that doesn't exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// The proposed text; absent when the file is deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed: Option<String>,
    /// Why the text now couldn't be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sources_are_tagged_by_kind() {
        let git = ModSource::Git(GitSource {
            url: "https://github.com/acme/m.git".into(),
            reference: Some("main".into()),
            subdir: None,
        });
        assert_eq!(
            serde_json::to_value(&git).unwrap(),
            json!({ "git": { "url": "https://github.com/acme/m.git", "ref": "main" } })
        );
        let local: ModSource =
            serde_json::from_value(json!({ "local": { "path": "/x" } })).unwrap();
        assert_eq!(local, ModSource::Local(LocalSource { path: "/x".into() }));
    }

    #[test]
    fn proposal_files_leave_out_false_flags() {
        let file = ProposalFile {
            root: RootId(0),
            path: "src/a.rs".into(),
            delete: false,
            create: true,
            changed: false,
        };
        assert_eq!(
            serde_json::to_value(&file).unwrap(),
            json!({ "root": 0, "path": "src/a.rs", "create": true })
        );
        assert_eq!(
            serde_json::to_value(ProposalStatus::Withdrawn).unwrap(),
            json!("withdrawn")
        );
    }

    #[test]
    fn states_are_snake_case() {
        assert_eq!(
            serde_json::to_value(ModState::NeedsConsent).unwrap(),
            json!("needs_consent")
        );
        assert_eq!(serde_json::to_value(ModState::Off).unwrap(), json!("off"));
    }

    #[test]
    fn upstream_is_null_until_checked() {
        let info = ModInfo {
            secrets_withheld: false,
            id: "a.b".into(),
            name: "A".into(),
            version: "1.0.0".into(),
            description: None,
            authors: vec![],
            homepage: None,
            source: ModSource::Local(LocalSource { path: "/x".into() }),
            pin: None,
            previous: None,
            upstream: None,
            state: ModState::Off,
            message: None,
            problems: vec![],
            consent: None,
            contributions: ModContributions::default(),
        };
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["upstream"], Value::Null);
        assert!(v.get("pin").is_none());
        assert_eq!(serde_json::from_value::<ModInfo>(v).unwrap(), info);
    }
}
