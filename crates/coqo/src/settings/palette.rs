// SPDX-License-Identifier: Apache-2.0

//! The palette's Settings mode (`#`, and a section of the mixed list): the
//! settings schema's sections and fields, and the Settings tab's own pages
//! (Keyboard shortcuts). A field matches on its title, key and description.
//! Picking one opens the Settings tab at its section.

use std::rc::Rc;

use coqo_ui::{
    gpui::{App, SharedString, Task, Window},
    widgets::Icon,
};

use super::page::{NavEntry, nav_entries};
use crate::{
    chat::tab::composer::fuzzy,
    commands::{PaletteItem, PaletteProvider, PaletteScope, palette},
};

/// The mode's prefix.
pub const PREFIX: &str = "#";

/// Register the provider. Called by `settings::page::init`.
pub fn init(cx: &mut App) {
    palette::register_provider(cx, Rc::new(SettingsProvider));
}

/// The Settings mode.
#[derive(Debug)]
pub struct SettingsProvider;

/// Case-insensitive substring match, for descriptions.
fn contains(haystack: &str, query: &str) -> bool {
    haystack.to_lowercase().contains(&query.to_lowercase())
}

/// The sections and fields matching `query`, best first. With no query,
/// the sections.
pub fn matches(query: &str, cx: &App) -> Vec<PaletteItem> {
    let settings = super::get(cx);
    let snapshot = settings.snapshot();
    let mut found: Vec<(i64, PaletteItem)> = Vec::new();
    for (ix, entry) in nav_entries(snapshot, cx).into_iter().enumerate() {
        let (id, title) = match &entry {
            NavEntry::Section { id, title } | NavEntry::Page { id, title } => (id, title),
        };
        let mut item = PaletteItem::new(format!("settings:{id}"), title.clone());
        item.icon = Some(Icon::Settings);
        item.detail = Some("Settings".into());
        if query.is_empty() {
            found.push((-(ix as i64), item));
        } else if let Some((score, positions)) = fuzzy(query, title) {
            item.highlights = positions;
            found.push((score + 30, item));
        }
    }
    if query.is_empty() {
        return found.into_iter().map(|(_, i)| i).collect();
    }
    for section in snapshot.map(|s| s.sections.as_slice()).unwrap_or_default() {
        for field in &section.fields {
            let by_title = fuzzy(query, &field.title);
            let score = if let Some((score, _)) = &by_title {
                *score + 20
            } else if let Some((score, _)) = fuzzy(query, &field.key) {
                score
            } else if contains(&field.description, query) {
                1
            } else {
                continue;
            };
            let mut item =
                PaletteItem::new(format!("settings:{}", section.id), field.title.clone());
            item.highlights = by_title.map(|(_, p)| p).unwrap_or_default();
            item.icon = Some(Icon::Settings);
            item.detail = Some(section.title.clone().into());
            found.push((score, item));
        }
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.into_iter().map(|(_, i)| i).collect()
}

impl PaletteProvider for SettingsProvider {
    fn prefix(&self) -> &'static str {
        PREFIX
    }

    fn label(&self) -> SharedString {
        "Settings".into()
    }

    fn order(&self) -> u8 {
        20
    }

    fn section_limit(&self) -> usize {
        4
    }

    fn placeholder(&self) -> SharedString {
        "Search settings".into()
    }

    fn empty_text(&self) -> SharedString {
        "No setting matches".into()
    }

    fn search(&self, query: &str, _: &PaletteScope, cx: &mut App) -> Task<Vec<PaletteItem>> {
        Task::ready(matches(query, cx))
    }

    fn confirm(&self, item: &PaletteItem, scope: &PaletteScope, window: &mut Window, cx: &mut App) {
        let Some(section) = item.id.strip_prefix("settings:") else {
            return;
        };
        let section = SharedString::from(section.to_owned());
        let Some(shell) = crate::shell::Shell::of_window(scope.window, cx) else {
            return;
        };
        shell.update(cx, |shell, cx| {
            shell.show_settings(Some(section), window, cx)
        });
    }
}
