// SPDX-License-Identifier: Apache-2.0

//! The palette's Recent mode (`~`, opened by `Ctrl/Cmd+E` and **Open
//! recent…**): the files, chats, skeleton reviews and walkthroughs opened lately in
//! any workspace, most recent first, from the list the file finder keeps
//! ([`RecentFiles`]). A file's row is the finder's (its glyph, name and
//! folder); a chat's leads with the chat icon and says its state. Typing
//! filters on the name. Picking one shows its workspace, then opens its tab.
//! The mode has a chip but no section in the mixed list: the files and the
//! agents have their own there.

use std::rc::Rc;

use coqo_protocol::methods::{
    agents::SessionId,
    skeletons::SkeletonId,
    walkthroughs::WalkthroughId,
    workspace::{RootId, WorkspaceId, WorkspaceInfo},
};
use coqo_ui::{
    dock::Dock,
    fuzzy::fuzzy,
    gpui::{self, App, Entity, SharedString, Task, Window},
    widgets::Icon,
};

use super::finder::{self, Query, RecentEntry, RecentFiles};
use crate::{
    activity::AgentActivity,
    agents::title,
    chat::state_name,
    commands::{self, Command, PaletteItem, PaletteProvider, PaletteScope, palette},
    workspace::{KnownWorkspaces, Workspaces},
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

/// Between the kind, the workspace and the rest in a row's id.
const SEP: char = '\u{1f}';

/// Where `workspace` is shown in a row: its name, unless it is the window's.
fn place_name(
    workspace: &WorkspaceId,
    current: Option<&WorkspaceInfo>,
    known: &[WorkspaceInfo],
) -> Option<Option<String>> {
    if current.is_some_and(|c| c.id == *workspace) {
        return Some(None);
    }
    // A workspace that is gone (a removed worktree) leaves its entries out.
    known
        .iter()
        .find(|w| w.id == *workspace)
        .map(|w| Some(w.name.clone()))
}

/// The recent rows of every workspace matching `query`: with none, in
/// recency order; with one, the best matches first, then by recency. A row
/// of another workspace says which in its detail.
pub fn matches(query: &str, scope: &PaletteScope, cx: &App) -> Vec<PaletteItem> {
    let Some(here) = scope.workspace.as_ref() else {
        return Vec::new();
    };
    let current = Workspaces::for_handle(scope.window, cx)
        .and_then(|w| w.read(cx).current().cloned())
        .filter(|info| info.id == *here);
    let known: Vec<WorkspaceInfo> = KnownWorkspaces::global(cx)
        .map(|k| k.read(cx).all().to_vec())
        .unwrap_or_default();
    let roots = finder::root_names(scope, cx);
    let activity = AgentActivity::global(cx);
    let none = Query {
        path: String::new(),
        line: None,
        column: None,
    };
    let mut found: Vec<(i64, usize, PaletteItem)> = Vec::new();
    for (ix, (workspace, entry)) in RecentFiles::all(cx).into_iter().enumerate() {
        let Some(place) = place_name(&workspace, current.as_ref(), &known) else {
            continue;
        };
        let w = &workspace.0;
        // `name_at`: where the title starts in the haystack.
        let (mut row, haystack, name_at) = match entry {
            RecentEntry::File(root, path) => {
                // Root names tell roots of this workspace apart only.
                let roots = if place.is_none() {
                    roots.as_slice()
                } else {
                    &[]
                };
                let mut row = finder::item(root, &path, &[], &none, roots);
                row.id = format!("file:{w}{SEP}{}", row.id).into();
                let at = path.len() - row.title.len();
                (row, path, at)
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
                let mut row = PaletteItem::new(format!("chat:{w}{SEP}{id}"), name.clone());
                row.icon = Some(Icon::MessageCircle);
                row.detail = Some(state_name(info.state).into());
                (row, name, 0)
            }
            RecentEntry::Skeleton { id, title } => {
                let name = if title.is_empty() {
                    "Skeleton".to_owned()
                } else {
                    title
                };
                let mut row = PaletteItem::new(format!("skeleton:{w}{SEP}{id}"), name.clone());
                row.icon = Some(Icon::ListTree);
                (row, name, 0)
            }
            RecentEntry::Walkthrough { id, title } => {
                let name = if title.is_empty() {
                    "Walkthrough".to_owned()
                } else {
                    title
                };
                let mut row = PaletteItem::new(format!("walkthrough:{w}{SEP}{id}"), name.clone());
                row.icon = Some(Icon::BookOpen);
                (row, name, 0)
            }
        };
        if let Some(place) = place {
            row.detail = Some(match row.detail.take() {
                Some(detail) => format!("{place} · {detail}").into(),
                None => place.into(),
            });
        }
        if query.is_empty() {
            found.push((0, ix, row));
            continue;
        }
        let Some((score, positions)) = fuzzy(query, &haystack) else {
            continue;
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

/// The target of a row of [`matches`]: its workspace and what it opens.
fn target_of(id: &str) -> Option<(WorkspaceId, RecentTarget)> {
    let (kind, rest) = id.split_once(':')?;
    let (workspace, rest) = rest.split_once(SEP)?;
    let workspace = WorkspaceId(workspace.to_owned());
    let target = match kind {
        "file" => {
            let (root, line, column, path) = finder::parse_item_id(rest)?;
            RecentTarget::File {
                root,
                line,
                column,
                path,
            }
        }
        "chat" => RecentTarget::Chat(rest.to_owned()),
        "skeleton" => RecentTarget::Skeleton(rest.to_owned()),
        "walkthrough" => RecentTarget::Walkthrough(rest.to_owned()),
        _ => return None,
    };
    Some((workspace, target))
}

/// What a recent row opens, once its workspace is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecentTarget {
    File {
        root: RootId,
        line: Option<u32>,
        column: Option<u32>,
        path: String,
    },
    Chat(String),
    Skeleton(String),
    Walkthrough(String),
}

/// Open `target` of `workspace` in `dock`, a tab of the workspace the
/// window shows. A skeleton or walkthrough that is gone shows its tab's
/// own message.
pub fn open_target(
    dock: &Entity<Dock>,
    workspace: &WorkspaceId,
    target: &RecentTarget,
    window: &mut Window,
    cx: &mut App,
) {
    match target {
        RecentTarget::File {
            root,
            line,
            column,
            path,
        } => {
            finder::open_file(
                dock, workspace, *root, path, *line, *column, false, window, cx,
            );
        }
        RecentTarget::Chat(id) => {
            crate::chat::open_session(dock.downgrade(), SessionId(id.clone()), window, cx)
        }
        RecentTarget::Skeleton(id) => {
            crate::skeleton::open(dock, SkeletonId(id.clone()), window, cx);
        }
        RecentTarget::Walkthrough(id) => {
            crate::walkthrough::open(
                dock,
                workspace.clone(),
                WalkthroughId(id.clone()),
                None,
                window,
                cx,
            );
        }
    }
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
        let Some((workspace, target)) = target_of(&item.id) else {
            return;
        };
        let Some(shell) = crate::shell::Shell::of_window(scope.window, cx) else {
            return;
        };
        shell.update(cx, |shell, cx| {
            shell.open_recent(workspace, target, window, cx)
        });
    }
}
