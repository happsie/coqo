// SPDX-License-Identifier: Apache-2.0

//! Project search (PLAN §6 `search`, issue #45): the Search sidebar pane over
//! the daemon's `search/run` and `search/replace`.
//!
//! Like Files and Git, it lives in the app crate until the mod API carries
//! UI contributions (#147), and plugs in only through the workbench
//! registries. The visual language is in `docs/design/search.md`.
//!
//! Keys: `Ctrl/Cmd+Shift+F` shows the pane with the query focused (and the
//! editor's selection as the query); `F4` / `Shift+F4` open the next and
//! previous match. In the pane, `Alt+C`, `Alt+W` and `Alt+R` toggle match
//! case, whole word and regular expression.

pub mod pane;

use coqo_ui::{
    gpui::{App, AppContext as _},
    slots::{SidebarPane, SidebarPanes},
};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

coqo_ui::gpui::actions!(
    search,
    [
        /// Show the Search pane with the query focused.
        ShowSearch,
        /// Open the next match (F4).
        NextMatch,
        /// Open the previous match (Shift+F4).
        PreviousMatch,
        /// Replace every match, after a confirmation.
        ReplaceAll,
        /// Toggle match case.
        ToggleCase,
        /// Toggle whole word.
        ToggleWord,
        /// Toggle regular expression.
        ToggleRegex,
    ]
);

/// The sidebar pane's id.
pub const PANE: &str = "search";
/// The pane's key context.
pub const KEY_CONTEXT: &str = "SearchPane";

#[cfg(target_os = "macos")]
const SHOW_KEY: &str = "cmd-shift-f";
#[cfg(not(target_os = "macos"))]
const SHOW_KEY: &str = "ctrl-shift-f";

/// Register the Search pane and its commands.
pub fn init(cx: &mut App) {
    use crate::commands::Command;
    crate::commands::palette::register_provider(cx, std::rc::Rc::new(TextProvider));
    crate::commands::register(
        cx,
        [
            Command::new("search.show", "Find in files", "Search", ShowSearch).key(SHOW_KEY),
            Command::new("search.next_match", "Next match", "Search", NextMatch).key("f4"),
            Command::new(
                "search.previous_match",
                "Previous match",
                "Search",
                PreviousMatch,
            )
            .key("shift-f4"),
            Command::new("search.replace_all", "Replace all", "Search", ReplaceAll)
                .context(KEY_CONTEXT),
            Command::new(
                "search.toggle_case",
                "Toggle match case",
                "Search",
                ToggleCase,
            )
            .key("alt-c")
            .context(KEY_CONTEXT),
            Command::new(
                "search.toggle_word",
                "Toggle whole word",
                "Search",
                ToggleWord,
            )
            .key("alt-w")
            .context(KEY_CONTEXT),
            Command::new(
                "search.toggle_regex",
                "Toggle regular expression",
                "Search",
                ToggleRegex,
            )
            .key("alt-r")
            .context(KEY_CONTEXT),
        ],
    );
    // The code editor binds `Cmd+Shift+F` to its own replace on macOS; in
    // Coqo it finds in files everywhere, as in other editors.
    #[cfg(target_os = "macos")]
    cx.bind_keys([coqo_ui::keys::binding(SHOW_KEY, ShowSearch, Some("Input"))]);
    SidebarPanes::register(
        cx,
        SidebarPane::new(PANE, "Search", 2, |dock, window, cx| {
            cx.new(|cx| pane::SearchPane::new(dock, window, cx)).into()
        })
        .with_icon(coqo_ui::widgets::Icon::Search),
    );
}

// ---- the palette's text mode -----------------------------------------------

/// The palette prefix of the text search mode.
pub const PALETTE_PREFIX: &str = "%";

/// The palette's "text in files" mode: one row that opens the Search pane
/// with the query (the pane does the searching).
#[derive(Debug)]
pub struct TextProvider;

impl crate::commands::PaletteProvider for TextProvider {
    fn prefix(&self) -> &'static str {
        PALETTE_PREFIX
    }

    fn label(&self) -> coqo_ui::gpui::SharedString {
        "Text".into()
    }

    fn section_title(&self) -> coqo_ui::gpui::SharedString {
        "Text in files".into()
    }

    fn order(&self) -> u8 {
        90
    }

    fn last(&self) -> bool {
        true
    }

    fn placeholder(&self) -> coqo_ui::gpui::SharedString {
        "Search text in files".into()
    }

    fn search(
        &self,
        query: &str,
        _: &crate::commands::PaletteScope,
        _: &mut App,
    ) -> coqo_ui::gpui::Task<Vec<crate::commands::PaletteItem>> {
        let title = if query.is_empty() {
            "Search in files".to_owned()
        } else {
            format!("Search for \"{query}\" in files")
        };
        let mut item = crate::commands::PaletteItem::new(format!("text:{query}"), title);
        item.icon = Some(coqo_ui::widgets::Icon::Search);
        coqo_ui::gpui::Task::ready(vec![item])
    }

    fn confirm(
        &self,
        item: &crate::commands::PaletteItem,
        scope: &crate::commands::PaletteScope,
        window: &mut coqo_ui::gpui::Window,
        cx: &mut App,
    ) {
        let query = item.id.strip_prefix("text:").unwrap_or_default().to_owned();
        let Some(shell) = crate::shell::Shell::of_window(scope.window, cx) else {
            return;
        };
        shell.update(cx, |shell, cx| {
            shell.show_search_for((!query.is_empty()).then_some(query), window, cx)
        });
    }
}

#[cfg(test)]
mod tests;
