// SPDX-License-Identifier: Apache-2.0

//! The Themes page of the Settings tab (#811, `docs/design/themes.md`).
//!
//! One `panel` card: the title and a line on what a theme is, then a row
//! per choice (System, zen dark, zen light, the user's themes by name).
//! Picking a row applies it at once and saves `appearance.theme`. A user's
//! theme has **Delete** (a second click confirms). Under the rows, **New
//! theme** copies the theme in use into a new file and makes it the theme
//! in use; the folder's path is beside it.

use coqo_ui::{
    ActiveTokens as _, Rgb, gpui,
    gpui::{
        AnyElement, App, AppContext as _, Context, Entity, FontWeight, InteractiveElement as _,
        IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
        Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
    },
    theme::Theme,
    widgets::{TestSupportExt as _, panel, primary, tooltip},
};

use super::editor::{EditorEvent, ThemeEditor};
use super::{Entry, SYSTEM, Themes};
use crate::commands::{self, Command};
use crate::settings::Settings;
use crate::settings::page::{CustomPage, OpenSettingsAt, register_page};

/// The page's id in the section list.
pub const PAGE: &str = "themes";
/// Its place: right after Appearance (10).
pub const ORDER: i32 = 12;
/// The command that opens it.
pub const OPEN_COMMAND: &str = "settings.open_themes";

/// Register the page and its palette command. Called by
/// `settings::page::init`.
pub fn register(cx: &mut App) {
    register_page(
        cx,
        CustomPage::new(PAGE, "Themes", ORDER, |window, cx| {
            cx.new(|cx| ThemesPage::new(window, cx)).into()
        }),
    );
    commands::register(
        cx,
        [Command::new(
            OPEN_COMMAND,
            "Choose a theme",
            "Preferences",
            OpenSettingsAt {
                section: PAGE.into(),
            },
        )],
    );
}

/// The Themes page.
pub struct ThemesPage {
    /// The theme whose Delete was clicked once.
    confirm_delete: Option<String>,
    /// The open editor (#812), instead of the list.
    editing: Option<Entity<ThemeEditor>>,
    /// Why the last action failed.
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ThemesPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThemesPage")
            .field("confirm_delete", &self.confirm_delete)
            .finish_non_exhaustive()
    }
}

impl ThemesPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Opening the page reads the folder, so a file added by hand shows.
        super::refresh(cx);
        Self {
            confirm_delete: None,
            editing: None,
            error: None,
            _subscriptions: vec![
                cx.observe_global::<Themes>(|_, cx| cx.notify()),
                cx.observe_global::<Settings>(|_, cx| cx.notify()),
            ],
        }
    }

    fn choose(&mut self, id: &str, cx: &mut Context<Self>) {
        self.confirm_delete = None;
        self.error = None;
        super::choose(id, cx);
        cx.notify();
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_delete = None;
        match super::create_from_active(cx) {
            Ok(id) => self.edit(&id, window, cx),
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// A copy of theme `id` (shipped or installed), opened in the editor.
    fn duplicate(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_delete = None;
        match super::duplicate(id, cx) {
            Ok(id) => self.edit(&id, window, cx),
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// Open the editor on the user's theme `id`, and make it the theme in
    /// use so the window previews it.
    pub fn edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = super::get(cx).find(id).filter(|e| !e.is_shipped()) else {
            return;
        };
        self.confirm_delete = None;
        self.error = None;
        super::choose(id, cx);
        let editor = cx.new(|cx| ThemeEditor::new(&entry, window, cx));
        self._subscriptions
            .push(cx.subscribe(&editor, |this, _, event, cx| match event {
                EditorEvent::Close => {
                    this.editing = None;
                    cx.notify();
                }
            }));
        self.editing = Some(editor);
        cx.notify();
    }

    /// The open editor.
    #[cfg(test)]
    pub fn editor(&self) -> Option<Entity<ThemeEditor>> {
        self.editing.clone()
    }

    fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.confirm_delete.as_deref() != Some(id) {
            self.confirm_delete = Some(id.to_owned());
        } else {
            self.confirm_delete = None;
            self.error = super::delete(id, cx).err();
        }
        cx.notify();
    }
}

/// A small preview of `theme`: its panel with a line of text and four
/// accent dots.
fn preview(theme: &Theme) -> gpui::Div {
    let p = &theme.palette;
    div()
        .w(px(56.))
        .h(px(34.))
        .flex_none()
        .rounded(px(8.))
        .bg(p.panel.hsla())
        .border_1()
        .border_color(p.border_strong.hsla())
        .p(px(6.))
        .flex()
        .flex_col()
        .justify_between()
        .child(div().w(px(26.)).h(px(4.)).rounded(px(2.)).bg(p.text.hsla()))
        .child(
            div()
                .flex()
                .gap(px(3.))
                .children(super::swatches(theme).into_iter().map(dot)),
        )
}

fn dot(color: Rgb) -> gpui::Div {
    div().size(px(7.)).rounded_full().bg(color.hsla())
}

impl ThemesPage {
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        id: &str,
        name: SharedString,
        detail: String,
        preview: gpui::Div,
        chosen: bool,
        entry: Option<&Entry>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let m = t.metrics.clone();
        let pick = id.to_owned();
        let problems = entry.map(|e| e.problems.clone()).unwrap_or_default();
        let deletable = entry.is_some_and(|e| !e.is_shipped());
        let confirming = self.confirm_delete.as_deref() == Some(id);
        let delete = deletable.then(|| {
            let id = id.to_owned();
            div()
                .id(SharedString::from(format!("theme-delete-{id}")))
                .test_support()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(8.))
                .text_size(m.text_xs)
                .cursor_pointer()
                .text_color(if confirming {
                    p.rose.hsla()
                } else {
                    p.text_subtle.hsla()
                })
                .hover(|s| s.bg(p.surface_strong.hsla()))
                .child(if confirming { "Delete?" } else { "Delete" })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.delete(&id, cx);
                }))
        });
        // A user's own theme is edited; a shipped or installed one is
        // copied first.
        let editable = entry.is_some_and(|e| !e.is_shipped() && e.source.is_none());
        let action = entry.map(|_| {
            let id = id.to_owned();
            let (label, tip) = if editable {
                ("Edit", "Change its colours")
            } else {
                ("Duplicate", "Edit a copy of your own")
            };
            div()
                .id(SharedString::from(format!(
                    "theme-{}-{id}",
                    label.to_lowercase()
                )))
                .test_support()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(8.))
                .text_size(m.text_xs)
                .cursor_pointer()
                .text_color(p.text_muted.hsla())
                .hover(|s| s.bg(p.surface_strong.hsla()))
                .tooltip(move |_, cx| tooltip(tip, cx))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if editable {
                        this.edit(&id, window, cx);
                    } else {
                        this.duplicate(&id, window, cx);
                    }
                }))
        });
        let issues = (!problems.is_empty()).then(|| {
            let count = problems.len();
            let text = problems.join("\n");
            div()
                .id(SharedString::from(format!("theme-problems-{id}")))
                .test_support()
                .text_size(m.text_xs)
                .text_color(p.rose.hsla())
                .tooltip(move |_, cx| tooltip(text.clone(), cx))
                .child(if count == 1 {
                    "1 problem".to_owned()
                } else {
                    format!("{count} problems")
                })
        });
        div()
            .id(SharedString::from(format!("theme-row-{id}")))
            .test_support()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(12.))
            .cursor_pointer()
            .when(chosen, |d| d.bg(p.surface_selected.hsla()))
            .when(!chosen, |d| d.hover(|s| s.bg(p.surface.hsla())))
            .child(preview)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_color(p.text.hsla())
                            .when(chosen, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(detail),
                    ),
            )
            .children(issues)
            .children(action)
            .children(delete)
            .when(chosen, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!("theme-chosen-{id}")))
                        .test_support()
                        .size(px(8.))
                        .rounded_full()
                        .bg(p.sage.hsla()),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| this.choose(&pick, cx)))
            .into_any_element()
    }
}

/// "Custom · dark · by Ana" and the like.
fn detail(entry: &Entry) -> String {
    let base = match entry.theme.appearance {
        coqo_ui::Appearance::Light => "light",
        _ => "dark",
    };
    let mut parts = vec![
        if entry.is_shipped() {
            "Shipped"
        } else {
            "Custom"
        }
        .to_owned(),
        base.to_owned(),
    ];
    if let Some(author) = &entry.author {
        parts.push(format!("by {author}"));
    }
    parts.join(" · ")
}

impl Render for ThemesPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(editor) = self.editing.clone() {
            let fill = cx.tokens().palette.panel;
            return panel(fill, cx)
                .id("settings-themes")
                .test_support()
                .size_full()
                .p(px(18.))
                .overflow_y_scroll()
                .child(editor);
        }
        let themes = super::get(cx);
        let chosen = crate::settings::get(cx).theme_id();
        let known = chosen == SYSTEM || themes.find(&chosen).is_some();
        let t = cx.tokens();
        let p = t.palette.clone();
        let m = t.metrics.clone();

        let mut rows = vec![
            self.row(
                SYSTEM,
                "System".into(),
                "Zen dark or zen light, following your operating system".into(),
                div()
                    .w(px(56.))
                    .h(px(34.))
                    .flex_none()
                    .flex()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.border_strong.hsla())
                    .child(
                        div()
                            .flex_1()
                            .rounded_l(px(7.))
                            .bg(coqo_ui::Palette::DARK.panel.hsla()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .rounded_r(px(7.))
                            .bg(coqo_ui::Palette::LIGHT.panel.hsla()),
                    ),
                chosen == SYSTEM || !known,
                None,
                cx,
            ),
        ];
        for entry in themes.all() {
            let id = entry.theme.id.to_string();
            rows.push(self.row(
                &id,
                entry.theme.name.clone(),
                detail(&entry),
                preview(&entry.theme),
                id == chosen,
                Some(&entry),
                cx,
            ));
        }

        let mut notes: Vec<String> = Vec::new();
        if !known {
            notes.push(format!(
                "There is no theme `{chosen}` in the themes folder, so Coqo uses System."
            ));
        }
        notes.extend(
            themes
                .broken()
                .iter()
                .map(|b| format!("{}: {}", b.file, b.why)),
        );
        if let Some(e) = &self.error {
            notes.push(e.clone());
        }

        let new = primary(
            div()
                .px(px(12.))
                .py(px(5.))
                .rounded(px(10.))
                .text_size(m.text_sm)
                .cursor_pointer()
                .child("New theme"),
            cx,
        )
        .id("themes-new")
        .test_support()
        .tooltip(|_, cx| tooltip("A copy of the theme in use, as a file of your own", cx))
        .on_click(cx.listener(|this, _, window, cx| this.create(window, cx)));

        panel(p.panel, cx)
            .id("settings-themes")
            .test_support()
            .size_full()
            .p(px(18.))
            .gap(px(12.))
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child("Themes"),
                    )
                    .child(
                        div()
                            .text_color(p.text_muted.hsla())
                            .child("A theme is one file. Make your own, or share one on GitHub."),
                    ),
            )
            .when(!notes.is_empty(), |d| {
                d.child(
                    div()
                        .id("themes-problems")
                        .test_support()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .px(px(14.))
                        .py(px(10.))
                        .rounded(px(12.))
                        .bg(p.surface.mix(p.rose, 0.14).hsla())
                        .border_1()
                        .border_color(p.rose.alpha(0.35))
                        .text_size(m.text_sm)
                        .text_color(p.text.hsla())
                        .children(notes.into_iter().map(|n| div().child(n))),
                )
            })
            .child(div().flex().flex_col().gap(px(2.)).children(rows))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .child(new)
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("themes-folder")
                            .test_support()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .font_family(m.font_mono.clone())
                            .child(themes.dir().display().to_string()),
                    ),
            )
    }
}
