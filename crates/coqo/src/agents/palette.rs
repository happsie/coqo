// SPDX-License-Identifier: Apache-2.0

//! The palette's Agents mode (`&`, and a section of the mixed list): the
//! open agent sessions from [`AgentActivity`], found by title, worktree
//! folder or workspace name. A row leads with the session's status dot
//! (working, waiting, idle). Picking one opens or focuses its chat.

use std::rc::Rc;

use coqo_protocol::methods::{agents::SessionId, workspace::WorkspaceId};
use coqo_ui::fuzzy::fuzzy;
use coqo_ui::gpui::{App, SharedString, Task, Window};

use super::{AgentTarget, ordered, title, workspace_name};
use crate::{
    activity::AgentActivity,
    chat::state_name,
    commands::{PaletteItem, PaletteProvider, PaletteScope, palette},
};

/// The mode's prefix.
pub const PREFIX: &str = "&";

/// Register the provider. Called by [`super::init`].
pub fn init(cx: &mut App) {
    palette::register_provider(cx, Rc::new(AgentsProvider));
}

/// The Agents mode.
#[derive(Debug)]
pub struct AgentsProvider;

/// The open sessions matching `query`, best first (in overview order with
/// no query).
pub fn matches(query: &str, cx: &App) -> Vec<PaletteItem> {
    let Some(activity) = AgentActivity::global(cx) else {
        return Vec::new();
    };
    let activity = activity.read(cx);
    let mut found: Vec<(i64, PaletteItem)> = Vec::new();
    for (ix, info) in ordered(activity.sessions()).into_iter().enumerate() {
        let name = title(info);
        let mut item = PaletteItem::new(format!("agent:{}", info.id.0), name.clone());
        item.status = Some(info.state);
        let workspace = workspace_name(info, cx);
        item.detail = Some(
            match &workspace {
                Some(w) => format!("{w} · {}", state_name(info.state)),
                None => state_name(info.state).to_owned(),
            }
            .into(),
        );
        if query.is_empty() {
            found.push((-(ix as i64), item));
            continue;
        }
        if let Some((score, positions)) = fuzzy(query, &name) {
            item.highlights = positions;
            found.push((score + 20, item));
            continue;
        }
        let folders = info
            .worktrees
            .iter()
            .filter_map(|w| w.path.rsplit(['/', '\\']).find(|s| !s.is_empty()))
            .map(str::to_owned);
        let other = folders.chain(workspace).find_map(|f| fuzzy(query, &f));
        if let Some((score, _)) = other {
            found.push((score, item));
        }
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.into_iter().map(|(_, i)| i).collect()
}

impl PaletteProvider for AgentsProvider {
    fn prefix(&self) -> &'static str {
        PREFIX
    }

    fn label(&self) -> SharedString {
        "Agents".into()
    }

    fn order(&self) -> u8 {
        30
    }

    fn section_limit(&self) -> usize {
        4
    }

    fn placeholder(&self) -> SharedString {
        "Search agents".into()
    }

    fn empty_text(&self) -> SharedString {
        "No agent matches".into()
    }

    fn search(&self, query: &str, _: &PaletteScope, cx: &mut App) -> Task<Vec<PaletteItem>> {
        Task::ready(matches(query, cx))
    }

    fn confirm(&self, item: &PaletteItem, scope: &PaletteScope, window: &mut Window, cx: &mut App) {
        let Some(id) = item.id.strip_prefix("agent:") else {
            return;
        };
        let id = SessionId(id.to_owned());
        let workspace = AgentActivity::global(cx)
            .and_then(|a| a.read(cx).info(&id).and_then(|i| i.workspace.clone()))
            .map(WorkspaceId);
        let Some(shell) = crate::shell::Shell::of_window(scope.window, cx) else {
            return;
        };
        shell.update(cx, |shell, cx| {
            shell.open_agent(workspace, AgentTarget::Chat(id), window, cx)
        });
    }
}
