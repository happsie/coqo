// SPDX-License-Identifier: Apache-2.0

//! Performing what a mod's view or command asks for (ADR 0055, "Actions"),
//! in the window the gesture came from, and only within the rules:
//!
//! - `open_file`: a file inside one of the workspace's roots (a path
//!   relative to the first root, or an absolute one inside a root), at a
//!   1-based line;
//! - `open_diff`: a path's working-tree diff, or a commit's, through the
//!   git tabs;
//! - `open_url`: `https` and `http` only;
//! - `open_tab` and `command`: the same mod's own only;
//! - `open_settings`: Settings → Mods, at the mod's card;
//! - `open_proposal`: one of the same mod's own proposed edits, in its
//!   review tab (`super::proposal`, #939).
//!
//! A refused action does nothing but log and say so over the workbench.
//! A mod can't act on its own: everything here answers a click or a
//! command, and an answer can't be another `event` or `command`, so one
//! gesture gets at most one answer (#1022).

use std::path::{Component, Path};

use coqo_protocol::methods::editor::{Position, Range};
use coqo_protocol::methods::mods::{self as mm, ProposalId, RunCommandParams};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId, WorkspaceRoot};
use coqo_protocol::modview::ViewAction;
use coqo_protocol::modwire::ActionResult;
use coqo_ui::{
    dock::AnyTab,
    gpui::{App, AppContext as _, Entity, Window},
};
use serde_json::Value;

use super::{Mods, log, name_of, tab};
use crate::codenav::Navigator;
use crate::daemon::Daemon;
use crate::git::{
    diff::{self as git_diff, DiffTab},
    history::{self, OpenCommit},
};
use crate::questions::navigate;
use crate::shell::Shell;
use crate::workspace::Workspaces;

/// Where an action comes from: which mod, and the workspace of the view
/// (or of the window, for a command).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub mod_id: String,
    pub workspace: Option<WorkspaceId>,
}

/// Perform `action` for `origin` in `window`.
pub fn perform(action: ViewAction, origin: &Origin, window: &mut Window, cx: &mut App) {
    if let Err(why) = try_perform(action, origin, window, cx) {
        refuse(origin, &why, window, cx);
    }
}

/// Perform the action a mod answered an event or a command with: JSON,
/// read as a [`ViewAction`].
pub fn perform_answer(action: Value, origin: &Origin, window: &mut Window, cx: &mut App) {
    match serde_json::from_value::<ViewAction>(action) {
        // An answer can't ask for another event: that would be the mod
        // acting on its own.
        Ok(ViewAction::Event { .. }) => refuse(
            origin,
            "it answered with an event, which only a click can send",
            window,
            cx,
        ),
        // Nor for a command: its answer could be another command, and the
        // chain would keep the mod "answering a gesture" for as long as it
        // liked (#1022). A command with a tab is `open_tab`; any other asks
        // the mod, which could have done that work in this answer.
        Ok(ViewAction::Command { .. }) => refuse(
            origin,
            "it answered with a command, which only a click or a key can run",
            window,
            cx,
        ),
        Ok(action) => perform(action, origin, window, cx),
        Err(e) => refuse(
            origin,
            &format!("it answered with an action Coqo doesn't know ({e})"),
            window,
            cx,
        ),
    }
}

/// Perform an action a mod gave as JSON (a status item's `onClick`), read
/// as a [`ViewAction`].
pub fn perform_value(action: Value, origin: &Origin, window: &mut Window, cx: &mut App) {
    match serde_json::from_value::<ViewAction>(action) {
        Ok(action) => perform(action, origin, window, cx),
        Err(e) => refuse(
            origin,
            &format!("its action isn't one Coqo knows ({e})"),
            window,
            cx,
        ),
    }
}

/// Log why `origin`'s action did nothing, and say so over the workbench.
pub(super) fn refuse(origin: &Origin, why: &str, window: &mut Window, cx: &mut App) {
    eprintln!("coqo: mod {}: refused an action: {why}", origin.mod_id);
    let text = format!("{}: {why}", name_of(&origin.mod_id, cx));
    if let Some(nav) = Navigator::for_window(window, cx) {
        nav.update(cx, |nav, cx| nav.say(text, window, cx));
    }
}

fn try_perform(
    action: ViewAction,
    origin: &Origin,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), String> {
    match action {
        ViewAction::Event { .. } => Err("an event can't be performed here".into()),
        ViewAction::OpenUrl { url } => {
            if !is_web_url(&url) {
                return Err(format!("only http and https links open, not “{url}”"));
            }
            cx.open_url(&url);
            Ok(())
        }
        ViewAction::OpenFile { path, line, column } => {
            let (workspace, roots) = workspace_roots(origin, window, cx)?;
            let (root, path) = in_roots(&roots, None, &path)?;
            let dock = dock(window, cx)?;
            let editor = navigate::open_file(&dock, &workspace, root, &path, window, cx)
                .ok_or("the file can't be opened")?;
            if let Some(line) = line {
                let at = Position::new(
                    line.saturating_sub(1),
                    column.unwrap_or(1).saturating_sub(1),
                );
                editor.update(cx, |e, cx| e.reveal(Some(Range::new(at, at)), window, cx));
            }
            Ok(())
        }
        ViewAction::OpenDiff { path, commit, root } => {
            let (workspace, roots) = workspace_roots(origin, window, cx)?;
            let dock = dock(window, cx)?;
            match (commit, path) {
                (Some(commit), path) => {
                    let root = pick_root(&roots, root.as_deref())?;
                    let path = match path {
                        Some(p) => Some(in_roots(&roots, Some(root), &p)?.1),
                        None => None,
                    };
                    let action = OpenCommit {
                        workspace,
                        root: root.id,
                        oid: commit,
                        path,
                    };
                    history::open_commit(&dock, &action, window, cx);
                    Ok(())
                }
                (None, Some(path)) => {
                    let start = root
                        .as_deref()
                        .map(|r| pick_root(&roots, Some(r)))
                        .transpose()?;
                    let (root, path) = in_roots(&roots, start, &path)?;
                    open_working_diff(&dock, workspace, root, path, window, cx);
                    Ok(())
                }
                (None, None) => Err("a diff needs a path or a commit".into()),
            }
        }
        ViewAction::OpenTab { tab, params } => {
            if !has_tab(&origin.mod_id, &tab, cx) {
                return Err(format!("it has no tab “{tab}”; a mod opens only its own"));
            }
            open_tab(
                &origin.mod_id,
                &tab,
                params.unwrap_or(Value::Null),
                window,
                cx,
            );
            Ok(())
        }
        ViewAction::Command { id } => {
            if !has_command(&origin.mod_id, &id, cx) {
                return Err(format!("it has no command “{id}”; a mod runs only its own"));
            }
            run_command(&origin.mod_id, &id, window, cx);
            Ok(())
        }
        ViewAction::OpenSettings => {
            open_settings(&origin.mod_id, window, cx);
            Ok(())
        }
        ViewAction::OpenProposal { proposal } => {
            // Whose it is, the daemon knows: checked once it answers.
            super::proposal::open_own(origin.clone(), ProposalId(proposal), window, cx);
            Ok(())
        }
    }
}

/// Whether `url` is an `https` or `http` URL.
pub fn is_web_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

fn dock(window: &Window, cx: &App) -> Result<Entity<coqo_ui::dock::Dock>, String> {
    Shell::dock_of(window.window_handle(), cx).ok_or_else(|| "this window has no tabs".into())
}

/// The workspace the action is for and its roots: the view's, which must
/// be the window's.
fn workspace_roots(
    origin: &Origin,
    window: &Window,
    cx: &App,
) -> Result<(WorkspaceId, Vec<WorkspaceRoot>), String> {
    let current = Workspaces::for_window(window, cx)
        .and_then(|w| w.read(cx).current().cloned())
        .ok_or("no folder is open")?;
    if origin.workspace.as_ref().is_some_and(|w| *w != current.id) {
        return Err("its workspace isn't this window's any more".into());
    }
    Ok((current.id, current.roots))
}

/// The root `name` names: its path, its name or its id. None is the first.
fn pick_root<'a>(
    roots: &'a [WorkspaceRoot],
    name: Option<&str>,
) -> Result<&'a WorkspaceRoot, String> {
    let Some(name) = name else {
        return roots
            .first()
            .ok_or_else(|| "the workspace has no folder".into());
    };
    roots
        .iter()
        .find(|r| r.path == name || r.name == name || r.id.0.to_string() == name)
        .ok_or_else(|| format!("the workspace has no folder “{name}”"))
}

/// Where `path` is: relative to `start` (the first root when `None`), or
/// absolute inside one of `roots`. Anything else, `..` among it, is
/// refused.
pub fn in_roots(
    roots: &[WorkspaceRoot],
    start: Option<&WorkspaceRoot>,
    path: &str,
) -> Result<(RootId, String), String> {
    let outside = || format!("“{path}” is outside this workspace");
    let p = Path::new(path);
    let (root, rel) = if p.is_absolute() {
        roots
            .iter()
            .filter(|r| start.is_none_or(|s| s.id == r.id))
            .find_map(|r| p.strip_prefix(&r.path).ok().map(|rel| (r, rel)))
            .ok_or_else(outside)?
    } else {
        let root = match start {
            Some(r) => r,
            None => roots.first().ok_or_else(outside)?,
        };
        (root, p)
    };
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_str().ok_or_else(outside)?.to_owned()),
            Component::CurDir => {}
            _ => return Err(outside()),
        }
    }
    if parts.is_empty() {
        return Err(format!("“{path}” isn't a file"));
    }
    Ok((root.id, parts.join("/")))
}

/// The working-tree diff of `root`, at `path`.
fn open_working_diff(
    dock: &Entity<coqo_ui::dock::Dock>,
    workspace: WorkspaceId,
    root: RootId,
    path: String,
    window: &mut Window,
    cx: &mut App,
) {
    let key = git_diff::key(&workspace, root, false);
    if let Some(open) = dock.read(cx).find_tab(git_diff::KIND, &key, cx) {
        let view = dock
            .read(cx)
            .tab(open)
            .and_then(|t| t.downcast::<DiffTab>())
            .map(|tab| tab.read(cx).view().clone());
        if let Some(view) = view {
            view.update(cx, |v, cx| v.select_file(&path, cx));
        }
        dock.update(cx, |dock, cx| dock.activate_tab(open, window, cx));
        return;
    }
    let tab = cx.new(|cx| DiffTab::new(workspace, root, false, Some(path), window, cx));
    dock.update(cx, |dock, cx| dock.open_tab(AnyTab::new(tab), window, cx));
}

fn has_tab(mod_id: &str, tab: &str, cx: &App) -> bool {
    Mods::info(mod_id, cx).is_some_and(|m| m.contributions.tabs.iter().any(|t| t.id == tab))
}

fn has_command(mod_id: &str, command: &str, cx: &App) -> bool {
    Mods::info(mod_id, cx).is_some_and(|m| m.contributions.commands.iter().any(|c| c.id == command))
}

/// Show mod `mod_id`'s tab `tab` with `params` in this window: the one open,
/// or a new one.
pub fn open_tab(mod_id: &str, tab: &str, params: Value, window: &mut Window, cx: &mut App) {
    let Some(dock) = Shell::dock_of(window.window_handle(), cx) else {
        return;
    };
    let key = tab::key(mod_id, tab, &params);
    if let Some(id) = dock.read(cx).find_tab(tab::KIND, &key, cx) {
        dock.update(cx, |dock, cx| dock.activate_tab(id, window, cx));
        return;
    }
    let tab = tab::new(mod_id, tab, params, window, cx);
    dock.update(cx, |dock, cx| dock.open_tab(tab, window, cx));
}

/// Show mod `mod_id`'s log tab in this window.
pub fn open_log(mod_id: &str, window: &mut Window, cx: &mut App) {
    let Some(dock) = Shell::dock_of(window.window_handle(), cx) else {
        return;
    };
    if let Some(id) = dock.read(cx).find_tab(log::KIND, mod_id, cx) {
        dock.update(cx, |dock, cx| dock.activate_tab(id, window, cx));
        return;
    }
    let tab = log::new(mod_id, window, cx);
    dock.update(cx, |dock, cx| dock.open_tab(tab, window, cx));
}

/// Settings → Mods, scrolled to mod `mod_id`'s card.
pub fn open_settings(mod_id: &str, window: &mut Window, cx: &mut App) {
    super::reveal_in_settings(mod_id, cx);
    window.dispatch_action(
        Box::new(crate::settings::page::OpenSettingsAt {
            section: crate::settings::mods::PAGE.into(),
        }),
        cx,
    );
}

/// Run mod `mod_id`'s command `command` in this window: a command with a
/// `tab` opens it; any other asks the mod (`mods/runCommand`) and performs
/// what it answers.
pub fn run_command(mod_id: &str, command: &str, window: &mut Window, cx: &mut App) {
    let origin = Origin {
        mod_id: mod_id.to_owned(),
        workspace: Workspaces::for_window(window, cx)
            .and_then(|w| w.read(cx).current().map(|c| c.id.clone())),
    };
    let Some(info) = Mods::info(mod_id, cx) else {
        refuse(&origin, "it isn't installed", window, cx);
        return;
    };
    let Some(cmd) = info.contributions.commands.iter().find(|c| c.id == command) else {
        refuse(
            &origin,
            &format!("it has no command “{command}”"),
            window,
            cx,
        );
        return;
    };
    if let Some(tab) = &cmd.tab {
        open_tab(mod_id, tab, Value::Null, window, cx);
        return;
    }
    let Some(daemon) = Daemon::global(cx) else {
        return;
    };
    let request = daemon.read(cx).request::<mm::RunCommand>(RunCommandParams {
        mod_id: mod_id.to_owned(),
        command: command.to_owned(),
        workspace: origin.workspace.as_ref().map(|w| w.0.clone()),
    });
    window
        .spawn(cx, async move |cx| {
            let result = request.await;
            cx.update(|window, cx| match result {
                Ok(ActionResult { action: None }) => {}
                Ok(ActionResult {
                    action: Some(action),
                }) => perform_answer(action, &origin, window, cx),
                Err(e) => refuse(&origin, &format!("the command didn't run: {e}"), window, cx),
            })
            .ok();
        })
        .detach();
}
