// SPDX-License-Identifier: Apache-2.0

//! The user's settings in the UI (issue #26, PLAN §8, ADR 0032).
//!
//! The daemon owns the settings (`settings/*`): the user's `settings.toml`
//! in Coqo's config directory, each workspace's `.coqo/settings.toml` over
//! it, and the schema mods contribute. The UI keeps the daemon's latest
//! [`GetResult`] in the [`Settings`] global and reads values from it:
//!
//! ```ignore
//! let on = settings::get(cx).bool(settings::AUTO_REVEAL, Some(&workspace.id));
//! settings::set(cx, settings::AUTO_REVEAL, Some(true.into()), None);
//! ```
//!
//! [`set`] applies the value at once (observers of [`Settings`] hear it) and
//! writes it through the daemon, which keeps the file's comments. Until the
//! daemon has answered the write, it stays applied over every snapshot, so
//! one fetched before the write reached the daemon can't put the old value
//! back (#698). Until the first answer, the user's file is read directly
//! ([`load`]), so the theme is right from the first frame.
//!
//! The settings page is [`page`]; the theme follows `appearance.theme`
//! ([`init`]).

pub mod about;
pub mod code_hosts;
pub mod daemon_list;
pub mod fonts;
pub mod keybindings;
pub mod language_servers;
pub mod logs;
pub mod mods;
pub mod page;
pub mod palette;
pub mod widgets;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use coqo_protocol::methods::settings::{self as setm, ChangesParams, GetParams, GetResult};
use coqo_protocol::methods::skeletons::SkeletonMode;
use coqo_protocol::methods::walkthroughs::WalkthroughMode;
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::{
    ActiveTokens as _, Appearance,
    gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task},
};
use serde_json::Value;

use crate::commands::keyfile;
use crate::daemon::Daemon;
use crate::workspace::KnownWorkspaces;

/// The file's name in the config directory.
pub const FILE_NAME: &str = "settings.toml";

/// `appearance.theme`: `system`, `dark`, `light` or a theme file's id
/// (`crate::themes`).
pub const THEME: &str = "appearance.theme";
/// `files.auto_reveal`: switching to a file tab reveals its file in the
/// tree (expands its folders, selects and scrolls to its row) without moving
/// the focus. Off by default.
pub const AUTO_REVEAL: &str = "files.auto_reveal";
/// `questions.findings_in_gutter`: findings an agent writes as text
/// (`file:line - issue`) become dismissible gutter notes linked to their
/// chat message (ADR 0030). On by default.
pub const FINDINGS_IN_GUTTER: &str = "questions.findings_in_gutter";

/// `chat.hide_tool_calls`: the chat's transcript leaves out tool calls
/// (#1114). Off by default.
pub const HIDE_TOOL_CALLS: &str = "chat.hide_tool_calls";
/// `chat.start_in`: `chat` or `terminal`, where a chat the user starts
/// opens (#1233). `chat` by default.
pub const START_IN: &str = "chat.start_in";

/// `alerts.system_notifications`: a new alert raises an OS notification
/// while no Coqo window has the focus (#554). On by default.
pub const ALERTS_SYSTEM_NOTIFICATIONS: &str = "alerts.system_notifications";
/// `alerts.notify_*`: which kinds of alert raise an OS notification (#1116),
/// each on by default. [`crate::alerts::notify::kind_setting`] maps an
/// alert's source to one.
pub const NOTIFY_PERMISSION: &str = "alerts.notify_permission";
pub const NOTIFY_QUESTION: &str = "alerts.notify_question";
pub const NOTIFY_SKELETON: &str = "alerts.notify_skeleton";
pub const NOTIFY_BLOCKED: &str = "alerts.notify_blocked";
pub const NOTIFY_DONE: &str = "alerts.notify_done";
pub const NOTIFY_OTHER: &str = "alerts.notify_other";

/// `appearance.suggest_shortcuts`: after a click on something that has a
/// keyboard shortcut, the status bar shows it. On by default.
pub const SUGGEST_SHORTCUTS: &str = "appearance.suggest_shortcuts";

/// `editor.copy_on_select`: selecting text anywhere copies it to the
/// clipboard (#1148). On by default.
pub const COPY_ON_SELECT: &str = "editor.copy_on_select";
/// `editor.format_on_save`: saving formats the file with its language
/// server first (#50). Off by default.
pub const FORMAT_ON_SAVE: &str = "editor.format_on_save";
/// `editor.organize_imports_on_save`: saving runs the language server's
/// organize imports first, before format on save (#487). Off by default.
pub const ORGANIZE_IMPORTS_ON_SAVE: &str = "editor.organize_imports_on_save";
/// `editor.tab_size`: columns per indent level, for formatting a file
/// whose `.editorconfig` and text don't say (#498). 4 by default.
pub const TAB_SIZE: &str = "editor.tab_size";
/// `editor.insert_spaces`: indent with spaces, for formatting a file whose
/// `.editorconfig` and text don't say (#498). On by default.
pub const INSERT_SPACES: &str = "editor.insert_spaces";

/// `terminal.font_size`: the terminal's font size in pixels (#527).
pub const TERMINAL_FONT_SIZE: &str = "terminal.font_size";
/// `terminal.font_family`: the terminal's font; empty is the editor font
/// (#527).
pub const TERMINAL_FONT_FAMILY: &str = "terminal.font_family";

/// `skeleton.mode`: `always`, `auto` or `never` (PLAN §7.11).
pub const SKELETON_MODE: &str = "skeleton.mode";

/// `walkthrough.mode`: `always`, `auto` or `never` (ADR 0062).
pub const WALKTHROUGH_MODE: &str = "walkthrough.mode";

/// `git.pull_mode`: `ff-only`, `rebase` or `merge` (ADR 0034).
pub const PULL_MODE: &str = "git.pull_mode";
/// `git.auto_fetch_minutes`: fetch every n minutes; 0 is off.
pub const AUTO_FETCH_MINUTES: &str = "git.auto_fetch_minutes";
/// `git.update_base_on_new_worktree`: the New worktree form's "Pull <base>
/// first" starts ticked (#1305).
pub const UPDATE_BASE_ON_NEW_WORKTREE: &str = "git.update_base_on_new_worktree";

/// The defaults of the settings the UI reads, for before the daemon sent
/// the schema (they match `coqod`'s `settings::workbench`).
fn ui_default(key: &str) -> Option<Value> {
    Some(match key {
        THEME => Value::String("system".into()),
        AUTO_REVEAL => Value::Bool(false),
        FINDINGS_IN_GUTTER => Value::Bool(true),
        HIDE_TOOL_CALLS => Value::Bool(false),
        START_IN => Value::String("chat".into()),
        ALERTS_SYSTEM_NOTIFICATIONS
        | NOTIFY_PERMISSION
        | NOTIFY_QUESTION
        | NOTIFY_SKELETON
        | NOTIFY_BLOCKED
        | NOTIFY_DONE
        | NOTIFY_OTHER => Value::Bool(true),
        SUGGEST_SHORTCUTS => Value::Bool(true),
        COPY_ON_SELECT => Value::Bool(true),
        FORMAT_ON_SAVE => Value::Bool(false),
        ORGANIZE_IMPORTS_ON_SAVE => Value::Bool(false),
        TAB_SIZE => Value::from(4),
        INSERT_SPACES => Value::Bool(true),
        TERMINAL_FONT_SIZE => Value::from(14),
        TERMINAL_FONT_FAMILY => Value::String(String::new()),
        SKELETON_MODE | WALKTHROUGH_MODE => Value::String("auto".into()),
        PULL_MODE => Value::String("ff-only".into()),
        AUTO_FETCH_MINUTES => Value::from(0),
        UPDATE_BASE_ON_NEW_WORKTREE => Value::Bool(true),
        _ => return None,
    })
}

/// Where the user's settings file is.
pub fn path() -> PathBuf {
    keyfile::config_dir().join(FILE_NAME)
}

/// The settings the UI knows: the daemon's latest snapshot, else what the
/// user's file said at start.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    /// The daemon's last `settings/get`.
    snapshot: Option<GetResult>,
    /// The user's file as read at start, by dotted key (no schema).
    local: BTreeMap<String, Value>,
    /// Why the last write failed, for the settings page.
    error: Option<String>,
    /// The writes the daemon hasn't answered yet, oldest first.
    in_flight: Vec<Write>,
    /// The id of the next write.
    next_write: u64,
}

/// A [`set`] the daemon hasn't answered yet.
#[derive(Debug, Clone, PartialEq)]
struct Write {
    id: u64,
    key: String,
    value: Option<Value>,
    workspace: Option<WorkspaceId>,
}

impl Global for Settings {}

impl Settings {
    /// The daemon's last snapshot: the schema, the files and their problems.
    pub fn snapshot(&self) -> Option<&GetResult> {
        self.snapshot.as_ref()
    }

    /// Why the last write failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The value of `key` in effect in `workspace` (`None`: the user's).
    pub fn value(&self, key: &str, workspace: Option<&WorkspaceId>) -> Option<Value> {
        if let Some(snapshot) = &self.snapshot
            && let Some(value) = snapshot.effective(key, workspace)
        {
            return Some(value);
        }
        self.local.get(key).cloned().or_else(|| ui_default(key))
    }

    /// A `true` / `false` setting; `false` when unknown or not a boolean.
    pub fn bool(&self, key: &str, workspace: Option<&WorkspaceId>) -> bool {
        self.value(key, workspace)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    /// Whether `workspace`'s own settings file sets `key`.
    pub fn workspace_sets(&self, key: &str, workspace: &WorkspaceId) -> bool {
        self.snapshot
            .as_ref()
            .and_then(|s| s.workspace(workspace))
            .is_some_and(|f| f.values.contains_key(key))
    }

    /// The skeleton mode the settings give `workspace`'s new chats.
    pub fn skeleton_mode(&self, workspace: Option<&WorkspaceId>) -> SkeletonMode {
        self.value(SKELETON_MODE, workspace)
            .as_ref()
            .and_then(Value::as_str)
            .and_then(SkeletonMode::parse)
            .unwrap_or_default()
    }

    /// Whether a chat the user starts in `workspace` opens in its agent's
    /// CLI (`chat.start_in` is `terminal`).
    pub fn starts_in_terminal(&self, workspace: Option<&WorkspaceId>) -> bool {
        self.value(START_IN, workspace)
            .as_ref()
            .and_then(Value::as_str)
            == Some("terminal")
    }

    /// The walkthrough mode the settings give `workspace`'s new chats.
    pub fn walkthrough_mode(&self, workspace: Option<&WorkspaceId>) -> WalkthroughMode {
        self.value(WALKTHROUGH_MODE, workspace)
            .as_ref()
            .and_then(Value::as_str)
            .and_then(WalkthroughMode::parse)
            .unwrap_or_default()
    }

    /// The appearance of the first frame: the zen theme the user chose,
    /// else `System`. A theme file's theme applies once [`init`] ran.
    pub fn theme(&self) -> Appearance {
        match self.theme_id().as_str() {
            "dark" => Appearance::Dark,
            "light" => Appearance::Light,
            _ => Appearance::System,
        }
    }

    /// The theme the user chose: `system`, `dark`, `light` or a theme
    /// file's id.
    pub fn theme_id(&self) -> String {
        self.value(THEME, None)
            .as_ref()
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::themes::SYSTEM)
            .to_owned()
    }

    /// Apply a write now and keep it until [`Self::written`].
    fn start_write(
        &mut self,
        key: &str,
        value: Option<Value>,
        workspace: Option<WorkspaceId>,
    ) -> u64 {
        let id = self.next_write;
        self.next_write += 1;
        self.apply(key, value.clone(), workspace.as_ref());
        self.error = None;
        self.in_flight.push(Write {
            id,
            key: key.to_owned(),
            value,
            workspace,
        });
        id
    }

    /// The daemon answered write `id`: a snapshot fetched from now on has
    /// it (or, if it failed, the daemon's values are right).
    fn written(&mut self, id: u64) {
        self.in_flight.retain(|w| w.id != id);
    }

    /// Take the daemon's `snapshot`, with the writes it may not have yet
    /// applied over it: it can have been read before they reached the
    /// daemon.
    fn receive(&mut self, snapshot: GetResult) {
        self.snapshot = Some(snapshot);
        for w in std::mem::take(&mut self.in_flight) {
            self.apply(&w.key, w.value.clone(), w.workspace.as_ref());
            self.in_flight.push(w);
        }
    }

    /// Put `value` into the snapshot's user or workspace file, as the
    /// daemon will once it wrote it.
    fn apply(&mut self, key: &str, value: Option<Value>, workspace: Option<&WorkspaceId>) {
        let values = match (&mut self.snapshot, workspace) {
            (Some(s), None) => Some(&mut s.user.values),
            (Some(s), Some(w)) => s
                .workspaces
                .iter_mut()
                .find(|f| &f.workspace == w)
                .map(|f| &mut f.file.values),
            (None, None) => Some(&mut self.local),
            (None, Some(_)) => None,
        };
        if let Some(values) = values {
            match value {
                Some(v) => values.insert(key.to_owned(), v),
                None => values.remove(key),
            };
        }
    }
}

/// Read the settings at `path`, without a schema: what a missing or broken
/// file has is nothing. For the first frame, before the daemon answers.
pub fn read(path: &Path) -> Settings {
    let local = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
        .map(|table| {
            let mut out = BTreeMap::new();
            flatten("", &table, &mut out);
            out
        })
        .unwrap_or_default();
    Settings {
        local,
        ..Settings::default()
    }
}

fn flatten(prefix: &str, table: &toml::Table, out: &mut BTreeMap<String, Value>) {
    for (key, value) in table {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            toml::Value::Table(t) => flatten(&path, t, out),
            other => {
                if let Ok(v) = serde_json::to_value(other) {
                    out.insert(path, v);
                }
            }
        }
    }
}

/// Read the user's settings at `path` into the app (see [`read`]).
pub fn load(path: &Path, cx: &mut App) {
    cx.set_global(read(path));
}

/// The app's settings (the defaults before [`load`]).
pub fn get(cx: &App) -> Settings {
    cx.try_global::<Settings>().cloned().unwrap_or_default()
}

fn set_global(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    let mut settings = get(cx);
    f(&mut settings);
    if cx.try_global::<Settings>() != Some(&settings) {
        cx.set_global(settings);
    }
}

/// Set `key` to `value` (`None`: remove it from the file, so the next
/// layer's value applies) in the user's file, or `workspace`'s. It applies
/// at once; the daemon writes it and says when it did (`settings/changes`).
/// A failed write is [`Settings::error`] and the daemon's values come back.
pub fn set(cx: &mut App, key: &str, value: Option<Value>, workspace: Option<WorkspaceId>) {
    set_then(cx, key, value, workspace, |_| {});
}

/// [`set`], then `after` once the daemon has answered the write.
pub fn set_then(
    cx: &mut App,
    key: &str,
    value: Option<Value>,
    workspace: Option<WorkspaceId>,
    after: impl FnOnce(&mut App) + 'static,
) {
    let Some(daemon) = Daemon::global(cx) else {
        set_global(cx, |s| {
            s.apply(key, value.clone(), workspace.as_ref());
            s.error = None;
        });
        after(cx);
        return;
    };
    let mut id = 0;
    set_global(cx, |s| {
        id = s.start_write(key, value.clone(), workspace.clone())
    });
    let write = daemon.read(cx).request::<setm::Set>(setm::SetParams {
        key: key.to_owned(),
        value,
        workspace,
    });
    let key = key.to_owned();
    cx.spawn(async move |cx| {
        let result = write.await;
        cx.update(|cx| {
            set_global(cx, |s| s.written(id));
            if let Err(e) = result {
                let message = match &e {
                    crate::daemon::DaemonError::Rpc(e) => e.message.clone(),
                    other => format!("{other:?}"),
                };
                eprintln!("coqo: cannot save `{key}`: {message}");
                set_global(cx, |s| s.error = Some(message));
            }
            if let Some(sync) = SettingsSync::global(cx) {
                sync.update(cx, |sync, cx| sync.fetch(cx));
            }
            after(cx);
        });
    })
    .detach();
}

/// Set `key` for the running app only, without writing it (tests).
#[cfg(test)]
pub fn set_local(cx: &mut App, key: &str, value: impl Into<Value>) {
    let value = value.into();
    set_global(cx, |s| s.apply(key, Some(value), None));
}

/// Flip a `true` / `false` setting in the user's file.
pub fn toggle(cx: &mut App, key: &str) {
    let on = get(cx).bool(key, None);
    set(cx, key, Some(Value::Bool(!on)), None);
}

/// Follows the daemon's settings into [`Settings`]. A GPUI global entity.
pub struct SettingsSync {
    /// The open workspaces the last fetch asked for.
    asked: Vec<WorkspaceId>,
    _fetch: Option<Task<()>>,
    _follow: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for SettingsSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsSync")
            .field("asked", &self.asked)
            .finish_non_exhaustive()
    }
}

struct GlobalSync(Entity<SettingsSync>);
impl Global for GlobalSync {}

/// Follow the daemon's settings, and apply `appearance.theme` whenever it
/// changes. Called from `main` after [`load`]; idempotent.
pub fn init(cx: &mut App) {
    if cx.has_global::<GlobalSync>() {
        return;
    }
    let sync = cx.new(|cx| {
        let mut subscriptions: Vec<Subscription> = daemon_list::on_reconnect(
            |this: &mut SettingsSync, cx| {
                this.follow(cx);
                this.fetch(cx);
            },
            cx,
        )
        .into_iter()
        .collect();
        if let Some(known) = KnownWorkspaces::global(cx) {
            subscriptions.push(cx.observe(&known, |this: &mut SettingsSync, _, cx| {
                if this.asked != open_workspaces(cx) {
                    this.fetch(cx);
                }
            }));
        }
        let mut sync = SettingsSync {
            asked: Vec::new(),
            _fetch: None,
            _follow: None,
            _subscriptions: subscriptions,
        };
        sync.follow(cx);
        sync.fetch(cx);
        sync
    });
    cx.set_global(GlobalSync(sync));
    crate::themes::init(cx);
    cx.observe_global::<Settings>(apply_theme).detach();
    cx.observe_global::<Settings>(apply_copy_on_select).detach();
    apply_copy_on_select(cx);
    cx.observe_global::<crate::themes::Themes>(apply_theme)
        .detach();
    apply_theme(cx);
}

/// Keep the shared selection code's copy-on-select switch in step with
/// `editor.copy_on_select` (#1148).
fn apply_copy_on_select(cx: &mut App) {
    let on = get(cx).bool(COPY_ON_SELECT, None);
    if coqo_ui::copy_on_select::enabled(cx) != on {
        coqo_ui::copy_on_select::set_enabled(on, cx);
    }
}

/// Apply the chosen theme to every window, if it is not the one in use: a
/// shipped or a theme file's, else (`system`, or a theme that is gone)
/// zen following the OS.
fn apply_theme(cx: &mut App) {
    if let Some(theme) = crate::themes::lookup(&get(cx).theme_id(), cx) {
        coqo_ui::theme::apply_theme(theme, cx);
        return;
    }
    if cx.tokens().follows_system() {
        return;
    }
    let choice = Appearance::System;
    let window = cx.windows().into_iter().next();
    let applied = window.is_some_and(|w| {
        w.update(cx, |_, window, cx| {
            coqo_ui::theme::apply(choice, Some(window), cx)
        })
        .is_ok()
    });
    if !applied {
        coqo_ui::theme::apply(choice, None, cx);
    }
}

/// The open workspaces the UI knows, for `settings/get`.
fn open_workspaces(cx: &App) -> Vec<WorkspaceId> {
    let mut ids: Vec<WorkspaceId> = KnownWorkspaces::global(cx)
        .map(|k| {
            k.read(cx)
                .all()
                .iter()
                .filter(|w| w.open)
                .map(|w| w.id.clone())
                .collect()
        })
        .unwrap_or_default();
    ids.sort_by(|a, b| a.0.cmp(&b.0));
    ids
}

impl SettingsSync {
    /// The app's follower, once [`init`] ran.
    pub fn global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalSync>().map(|g| g.0.clone())
    }

    /// Get the settings again.
    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = daemon_list::connected(cx) else {
            return;
        };
        self.asked = open_workspaces(cx);
        let got = daemon.read(cx).request::<setm::Get>(GetParams {
            workspaces: self.asked.clone(),
        });
        self._fetch = Some(cx.spawn(async move |_, cx| {
            let result = got.await;
            cx.update(|cx| match result {
                Ok(snapshot) => set_global(cx, |s| s.receive(snapshot)),
                Err(e) => eprintln!("coqo: cannot get the settings: {e:?}"),
            });
        }));
    }

    /// Follow `settings/changes`: each change is a fetch.
    fn follow(&mut self, cx: &mut Context<Self>) {
        if let Some(task) = daemon_list::follow::<Self, setm::Changes>(
            ChangesParams {},
            |this, cx| this.fetch(cx),
            cx,
        ) {
            self._follow = Some(task);
        }
    }
}
