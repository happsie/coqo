// SPDX-License-Identifier: Apache-2.0

//! The theme editor (#812, `docs/design/themes.md`): a user's theme on the
//! Themes page, every colour a swatch and a hex field.
//!
//! The theme being edited is the theme in use, so the whole window is the
//! preview. A field applies as soon as it holds a full `#RRGGBB`: it is
//! written to the theme file (keeping its comments), the folder is read
//! again and the theme re-applied. **Reset** removes the key, so the base's
//! colour (zen dark or light, by the theme's base) applies. A text colour
//! under 4.5:1 on any background says its worst pair.

use std::path::PathBuf;

use coqo_ui::{
    ActiveTokens as _, Appearance, Rgb,
    gpui::{
        self, AnyElement, App, AppContext as _, Context, Entity, EventEmitter, Focusable as _,
        FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
        prelude::FluentBuilder as _, px, relative,
    },
    input::{PromptInput, PromptInputEvent},
    theme::Theme,
    widgets::{TestSupportExt as _, section_label, tooltip},
};

use super::file::{self, EDITOR_SYNTAX, GROUPS};
use super::{Entry, Themes};
use crate::settings::page::{segment, segmented};

/// WCAG AA for text.
const AA: f64 = 4.5;

/// One colour the editor lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    /// `colors` or `syntax`.
    pub table: &'static str,
    pub key: &'static str,
}

impl Field {
    /// `colors.panel`, `syntax.keyword`: its id, and the key it is in the file.
    pub fn id(&self) -> String {
        format!("{}.{}", self.table, self.key)
    }

    /// Its colour in `theme`.
    fn value(&self, theme: &Theme) -> Option<Rgb> {
        match self.table {
            "colors" => theme.palette.get(self.key),
            _ => theme.syntax_color(self.key),
        }
    }

    /// Whether `entry`'s file sets it.
    fn is_set(&self, entry: &Entry) -> bool {
        entry.file.as_ref().is_some_and(|f| match self.table {
            "colors" => f.colors.contains_key(self.key),
            _ => f.syntax.contains_key(self.key),
        })
    }
}

/// Every field, by group.
pub fn groups() -> Vec<(&'static str, Vec<Field>)> {
    let mut out: Vec<(&'static str, Vec<Field>)> = GROUPS
        .iter()
        .map(|(group, keys)| {
            let fields = keys
                .iter()
                .map(|key| Field {
                    table: "colors",
                    key,
                })
                .collect();
            (*group, fields)
        })
        .collect();
    out.push((
        "Syntax",
        EDITOR_SYNTAX
            .iter()
            .map(|key| Field {
                table: "syntax",
                key,
            })
            .collect(),
    ));
    out
}

/// The worst contrast of text colour `key` on the backgrounds of `theme`,
/// if it is under AA: the ratio and the background's name.
pub fn weak_contrast(theme: &Theme, key: &str) -> Option<(f64, &'static str)> {
    theme
        .palette
        .text_pairs()
        .into_iter()
        .filter(|(fg, ..)| *fg == key)
        .map(|(_, fg, bg_name, bg)| (fg.contrast(bg), bg_name))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .filter(|(ratio, _)| *ratio < AA)
}

/// What the editor tells the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorEvent {
    /// Back to the list.
    Close,
}

/// The editor of theme `id`.
pub struct ThemeEditor {
    id: String,
    path: PathBuf,
    name: Entity<PromptInput>,
    fields: Vec<(Field, Entity<PromptInput>)>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ThemeEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThemeEditor")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<EditorEvent> for ThemeEditor {}

impl ThemeEditor {
    /// The editor of `entry`, a user's theme.
    pub fn new(entry: &Entry, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let id = entry.theme.id.to_string();
        let path = entry.path.clone().unwrap_or_default();
        let mut subscriptions = Vec::new();
        let name = cx.new(|cx| {
            let mut input = PromptInput::new("Name", 1, 1, window, cx);
            input.set_text(entry.theme.name.clone(), window, cx);
            input
        });
        subscriptions.push(cx.subscribe(&name, |this, input, event, cx| {
            if *event == PromptInputEvent::Changed {
                let text = input.read(cx).text(cx);
                this.rename(text.trim(), cx);
            }
        }));
        let mut fields = Vec::new();
        for (_, group) in groups() {
            for field in group {
                let value = field.value(&entry.theme).map(Rgb::hex).unwrap_or_default();
                let input = cx.new(|cx| {
                    let mut input = PromptInput::new("#RRGGBB", 1, 1, window, cx);
                    input.set_text(value, window, cx);
                    input
                });
                subscriptions.push(cx.subscribe(&input, move |this, input, event, cx| {
                    if *event == PromptInputEvent::Changed {
                        let text = input.read(cx).text(cx);
                        this.typed(field, &text, cx);
                    }
                }));
                fields.push((field, input));
            }
        }
        subscriptions.push(cx.observe_global_in::<Themes>(window, |this, window, cx| {
            this.sync(window, cx);
            cx.notify();
        }));
        Self {
            id,
            path,
            name,
            fields,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    /// The theme's id.
    #[cfg(test)]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The field `id`'s input (`colors.panel`).
    #[cfg(test)]
    pub fn input_for(&self, id: &str) -> Option<Entity<PromptInput>> {
        self.fields
            .iter()
            .find(|(f, _)| f.id() == id)
            .map(|(_, i)| i.clone())
    }

    /// The name field.
    #[cfg(test)]
    pub fn name_input(&self) -> Entity<PromptInput> {
        self.name.clone()
    }

    fn entry(&self, cx: &App) -> Option<Entry> {
        cx.try_global::<Themes>()?.find(&self.id)
    }

    /// Write `key` = `value` (or remove it) and apply the result.
    fn write(&mut self, table: Option<&str>, key: &str, value: Option<&str>, cx: &mut App) {
        self.error = file::write_key(&self.path, table, key, value).err();
        super::refresh(cx);
    }

    fn typed(&mut self, field: Field, text: &str, cx: &mut Context<Self>) {
        let Some(color) = file::parse_full(text) else {
            return;
        };
        let Some(entry) = self.entry(cx) else {
            return;
        };
        // Already its colour (the base's too: nothing to write).
        if field.value(&entry.theme) == Some(color) {
            return;
        }
        self.write(Some(field.table), field.key, Some(&color.hex()), cx);
        cx.notify();
    }

    fn rename(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(cx) else {
            return;
        };
        if name.is_empty() || entry.theme.name.as_ref() == name {
            return;
        }
        self.write(None, "name", Some(name), cx);
        cx.notify();
    }

    fn set_base(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        let value = match appearance {
            Appearance::Light => "light",
            _ => "dark",
        };
        self.write(None, "appearance", Some(value), cx);
        cx.notify();
    }

    fn reset(&mut self, field: Field, cx: &mut Context<Self>) {
        self.write(Some(field.table), field.key, None, cx);
        cx.notify();
    }

    /// Show the file's colours in the fields that aren't being typed in.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(cx) else {
            return;
        };
        for (field, input) in &self.fields {
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            let shown = file::parse_full(&input.read(cx).text(cx));
            let value = field.value(&entry.theme);
            if !focused && shown != value {
                let text = value.map(Rgb::hex).unwrap_or_default();
                input.update(cx, |input, cx| input.set_text(text, window, cx));
            }
        }
    }

    fn row(
        &self,
        field: Field,
        input: &Entity<PromptInput>,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let color = field.value(&entry.theme);
        let typed = input.read(cx).text(cx);
        let invalid = !typed.trim().is_empty() && file::parse_full(&typed).is_none();
        let id = field.id();
        let reset = field.is_set(entry).then(|| {
            div()
                .id(SharedString::from(format!("theme-reset-{id}")))
                .test_support()
                .text_size(m.text_xs)
                .text_color(p.text_subtle.hsla())
                .cursor_pointer()
                .tooltip(|_, cx| tooltip("Use the base theme's colour", cx))
                .child("Reset")
                .on_click(cx.listener(move |this, _, _, cx| this.reset(field, cx)))
        });
        let weak = (field.table == "colors")
            .then(|| weak_contrast(&entry.theme, field.key))
            .flatten()
            .map(|(ratio, bg)| {
                div()
                    .id(SharedString::from(format!("theme-contrast-{}", field.key)))
                    .test_support()
                    .text_size(m.text_xs)
                    .text_color(p.rose.hsla())
                    .tooltip(|_, cx| tooltip("Text needs 4.5:1 to read well", cx))
                    .child(format!("{ratio:.1}:1 on {bg}"))
            });
        div()
            .id(SharedString::from(format!("theme-field-{id}")))
            .test_support()
            .w(relative(0.5))
            .min_w(px(320.))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(10.))
            .hover(|s| s.bg(p.surface.hsla()))
            .child(
                div()
                    .size(px(22.))
                    .flex_none()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(p.border_strong.hsla())
                    .when_some(color, |d, c| d.bg(c.hsla())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .font_family(m.font_mono.clone())
                            .text_size(m.text_sm)
                            .text_color(p.text.hsla())
                            .child(field.key),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(file::purpose(field.key)),
                    ),
            )
            .children(weak)
            .children(reset)
            .child(
                div()
                    .w(px(124.))
                    .flex_none()
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(9.))
                    .bg(p.ground.hsla())
                    .border_1()
                    .border_color(if invalid {
                        p.rose.hsla()
                    } else {
                        gpui::transparent_black()
                    })
                    .font_family(m.font_mono.clone())
                    .text_size(m.text_sm)
                    .child(input.clone()),
            )
            .into_any_element()
    }
}

impl Render for ThemeEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let back = div()
            .id("themes-back")
            .test_support()
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla())
            .cursor_pointer()
            .hover(|s| s.text_color(p.text.hsla()))
            .child("‹ All themes")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Close)));
        let Some(entry) = self.entry(cx) else {
            return div()
                .id("theme-editor")
                .test_support()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(back)
                .child(
                    div()
                        .text_color(p.text_muted.hsla())
                        .child("This theme's file is gone."),
                );
        };
        let light = entry.theme.appearance == Appearance::Light;
        let base = segmented(cx)
            .child(
                segment("theme-base-dark".into(), "Dark".into(), !light, cx)
                    .test_support()
                    .on_click(cx.listener(|this, _, _, cx| this.set_base(Appearance::Dark, cx))),
            )
            .child(
                segment("theme-base-light".into(), "Light".into(), light, cx)
                    .test_support()
                    .on_click(cx.listener(|this, _, _, cx| this.set_base(Appearance::Light, cx))),
            );
        let mut sections = Vec::new();
        for (group, fields) in groups() {
            let rows: Vec<AnyElement> = fields
                .iter()
                .filter_map(|f| {
                    let input = self.fields.iter().find(|(g, _)| g == f)?.1.clone();
                    Some(self.row(*f, &input, &entry, cx))
                })
                .collect();
            sections.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(section_label(group, cx))
                    .child(div().flex().flex_wrap().children(rows)),
            );
        }
        let error = self.error.clone();
        div()
            .id("theme-editor")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(back)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .id("theme-name")
                            .test_support()
                            .w(px(260.))
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(9.))
                            .bg(p.ground.hsla())
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(m.text_sm)
                            .text_color(p.text_muted.hsla())
                            .child("Base"),
                    )
                    .child(base)
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .font_family(m.font_mono.clone())
                            .child(self.path.display().to_string()),
                    ),
            )
            .when_some(error, |d, e| {
                d.child(
                    div()
                        .text_size(m.text_sm)
                        .text_color(p.rose.hsla())
                        .child(e),
                )
            })
            .children(sections)
    }
}
