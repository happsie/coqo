// SPDX-License-Identifier: Apache-2.0

//! The palette's Recent mode (`~`, opened by `Ctrl/Cmd+E` and **Open
//! recent…**): the files and chats the window's workspace opened lately,
//! most recent first, from the list the file finder keeps
//! ([`RecentFiles`]). A file's row is the finder's (its glyph, name and
//! folder); a chat's leads with the chat icon and says its state. Typing
//! filters on the name. Picking a file opens its tab; a chat opens its tab.
//! The mode has a chip but no section in the mixed list: the files and the
//! agents have their own there.

use std::rc::Rc;

use coqo_protocol::methods::agents::SessionId;
use coqo_ui::{
    fuzzy::fuzzy,
    gpui::{self, App, SharedString, Task, Window},
    widgets::Icon,
};

use super::finder::{self, Query, RecentEntry, RecentFiles};
use crate::{
    activity::AgentActivity,
    agents::{AgentTarget, title},
    chat::state_name,
    commands::{self, Command, PaletteItem, PaletteProvider, PaletteScope, palette},
};

/// The mode's prefix.
pub const PREFIX: &str = "~";

/// Command id of [`OpenRecent`].
pub const OPEN_RECENT: &str = "files.recent";

#[cfg(target_os = "macos")]
pub(crate) const OPEN_RECENT_KEY: &str = "cmd-e";
#[cfg(not(target_os = "macos"))]
pub(crate) const OPEN_RECENT_KEY: &str = "ctrl-e";

gpui::actions!(
    recent_files,
    [
        /// Open the palette on the recently opened files and chats.
        OpenRecent,
    ]
);

/// Register the mode and its command. Called by [`super::init`].
pub fn init(cx: &mut App) {
    palette::register_provider(cx, Rc::new(RecentProvider));
    cx.on_action(|_: &OpenRecent, cx| commands::open_in_active_window(PREFIX, cx));
    commands::register(
        cx,
        [Command::new(OPEN_RECENT, "Open recent…", "File", OpenRecent).key(OPEN_RECENT_KEY)],
    );
}

/// The Recent mode.
#[derive(Debug)]
pub struct RecentProvider;

/// The recent rows of `scope`'s workspace matching `query`: with none, in
/// recency order; with one, the best matches first, then by recency.
pub fn matches(query: &str, scope: &PaletteScope, cx: &App) -> Vec<PaletteItem> {
    let Some(workspace) = scope.workspace.as_ref() else {
        return Vec::new();
    };
    let roots = finder::root_names(scope, cx);
    let activity = AgentActivity::global(cx);
    let none = Query {
        path: String::new(),
        line: None,
        column: None,
    };
    let mut found: Vec<(i64, usize, PaletteItem)> = Vec::new();
    for (ix, entry) in RecentFiles::all_of(workspace, cx).into_iter().enumerate() {
        let (mut row, haystack) = match entry {
            RecentEntry::File(root, path) => {
                let mut row = finder::item(root, &path, &[], &none, &roots);
                row.id = format!("file:{}", row.id).into();
                (row, path)
            }
            RecentEntry::Chat(id) => {
                let Some(info) = activity
                    .as_ref()
                    .and_then(|a| a.read(cx).info(&SessionId(id.clone())).cloned())
                    .filter(|i| !i.closed)
                else {
                    continue;
                };
                let name = title(&info);
                let mut row = PaletteItem::new(format!("chat:{id}"), name.clone());
                row.icon = Some(Icon::MessageCircle);
                row.detail = Some(state_name(info.state).into());
                (row, name)
            }
        };
        if query.is_empty() {
            found.push((0, ix, row));
            continue;
        }
        let Some((score, positions)) = fuzzy(query, &haystack) else {
            continue;
        };
        // Highlights are offsets in the title: the file's name, or the
        // chat's whole title.
        let name_at = if row.id.starts_with("chat:") {
            0
        } else {
            haystack.len() - row.title.len()
        };
        row.highlights = positions
            .into_iter()
            .filter_map(|p| p.checked_sub(name_at))
            .collect();
        found.push((score, ix, row));
    }
    found.sort_by_key(|(score, ix, _)| (std::cmp::Reverse(*score), *ix));
    found.into_iter().map(|(_, _, row)| row).collect()
}

impl PaletteProvider for RecentProvider {
    fn prefix(&self) -> &'static str {
        PREFIX
    }

    fn label(&self) -> SharedString {
        "Recent".into()
    }

    fn order(&self) -> u8 {
        60
    }

    fn listed(&self) -> bool {
        false
    }

    fn placeholder(&self) -> SharedString {
        "Search recent files and chats".into()
    }

    fn empty_text(&self) -> SharedString {
        "Nothing opened here yet".into()
    }

    fn search(&self, query: &str, scope: &PaletteScope, cx: &mut App) -> Task<Vec<PaletteItem>> {
        Task::ready(matches(query, scope, cx))
    }

    fn confirm(&self, item: &PaletteItem, scope: &PaletteScope, window: &mut Window, cx: &mut App) {
        let Some(workspace) = scope.workspace.clone() else {
            return;
        };
        if let Some(id) = item.id.strip_prefix("chat:") {
            let Some(shell) = crate::shell::Shell::of_window(scope.window, cx) else {
                return;
            };
            let id = SessionId(id.to_owned());
            shell.update(cx, |shell, cx| {
                shell.open_agent(Some(workspace), AgentTarget::Chat(id), window, cx)
            });
            return;
        }
        let Some(dock) = scope.dock.upgrade() else {
            return;
        };
        let Some((root, line, column, path)) = item
            .id
            .strip_prefix("file:")
            .and_then(finder::parse_item_id)
        else {
            return;
        };
        finder::open_file(
            &dock, &workspace, root, &path, line, column, false, window, cx,
        );
    }
}
