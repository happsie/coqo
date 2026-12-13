// SPDX-License-Identifier: Apache-2.0

//! The command palette (board 1's command search): a field and a list of
//! what matches, from one **provider** at a time.
//!
//! A provider is a mode. It is picked by the field's first character: `>`
//! is the commands ([`super::CommandsProvider`]), and a provider registered
//! with the empty prefix is the default mode (the file finder, #162).
//! Until one is, the commands serve the default mode too. `@` (symbols) and
//! `#` are free for later providers:
//!
//! ```ignore
//! palette::register_provider(cx, Rc::new(FilesProvider::new()));   // prefix ""
//! palette::register_provider(cx, Rc::new(SymbolsProvider::new())); // prefix "@"
//! ```
//!
//! A provider answers a query with a [`Task`] of [`PaletteItem`]s (the
//! daemon can do the work) and runs the item the user confirms, with the
//! [`PaletteScope`]: the window, where the focus was before the palette
//! opened, and the dock to open tabs in.
//!
//! Keys: ↑/↓ move, Enter runs, Esc closes. The field is a text field, so no
//! plain-key shortcut fires while typing in it (#266).

use coqo_ui::popup::popup;
use std::{any::TypeId, ops::Range, rc::Rc};

use coqo_protocol::methods::{agents::AgentState, workspace::WorkspaceId};
use coqo_ui::{
    ActiveTokens as _,
    dock::Dock,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle,
        Focusable as _, FontWeight, Global, HighlightStyle, Hsla, InteractiveElement as _,
        IntoElement, KeyContext, ParentElement as _, Render, ScrollHandle, SharedString,
        StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, Task, WeakEntity,
        Window, div, px,
    },
    input::{InputEnter, PromptInput, PromptInputEvent, PromptKey},
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon, kbd},
};

/// The palette's key context.
pub const KEY_CONTEXT: &str = "CommandPalette";

/// The palette is centred under the dock's tab strip, at most this wide (the
/// top bar's command search used to give it its width; without the top bar
/// it would take the whole window)...
const MAX_WIDTH: f32 = 560.;
/// ...and not narrower than this.
const MIN_WIDTH: f32 = 420.;
/// How tall the list gets before it scrolls.
const LIST_MAX: f32 = 380.;

/// Where the palette was opened from: what a provider needs to run an item.
#[derive(Clone)]
pub struct PaletteScope {
    /// The window.
    pub window: AnyWindowHandle,
    /// What had the focus before the palette took it. Commands run there.
    pub focus: Option<FocusHandle>,
    /// The key contexts from the window down to that focus.
    pub context: Vec<KeyContext>,
    /// The types of the actions that focus path (and the app) handles.
    pub actions: Vec<TypeId>,
    /// The window's dock, to open tabs in.
    pub dock: WeakEntity<Dock>,
    /// The window's workspace, if one is open.
    pub workspace: Option<WorkspaceId>,
}

impl std::fmt::Debug for PaletteScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PaletteScope")
            .field("context", &self.context)
            .field("workspace", &self.workspace)
            .finish_non_exhaustive()
    }
}

impl PaletteScope {
    /// The scope of `window` now: its focus (or `fallback` without one),
    /// that focus path's contexts and the actions it handles.
    pub fn capture(
        fallback: Option<FocusHandle>,
        dock: WeakEntity<Dock>,
        workspace: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        if window.focused(cx).is_none()
            && let Some(fallback) = &fallback
        {
            window.focus(fallback, cx);
        }
        let mut actions: Vec<TypeId> = window
            .available_actions(cx)
            .iter()
            .map(|a| a.as_any().type_id())
            .collect();
        actions.sort();
        actions.dedup();
        Self {
            window: window.window_handle(),
            focus: window.focused(cx),
            context: window.context_stack(),
            actions,
            dock,
            workspace,
        }
    }

    /// Whether an action of type `action` would be handled where the focus
    /// was.
    pub fn handles(&self, action: TypeId) -> bool {
        self.actions.binary_search(&action).is_ok()
    }
}

/// One row of the palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    /// The provider's key for it (a command id, a path).
    pub id: SharedString,
    /// The main text.
    pub title: SharedString,
    /// Byte offsets of the matched characters in `title`.
    pub highlights: Vec<usize>,
    /// Shown before the title, quieter (a command's category).
    pub prefix: Option<SharedString>,
    /// Shown after the title, quieter (a file's folder).
    pub detail: Option<SharedString>,
    /// Its keys, as shown (`Ctrl Shift P`).
    pub keys: Option<SharedString>,
    pub icon: Option<Icon>,
    /// A file name: the row leads with its glyph (`files::glyph`), like the
    /// file tree.
    pub glyph: Option<SharedString>,
    /// Recently used: the list labels it.
    pub recent: bool,
    /// An agent session's state: the row leads with its status dot.
    pub status: Option<AgentState>,
}

impl PaletteItem {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            highlights: Vec::new(),
            prefix: None,
            detail: None,
            keys: None,
            icon: None,
            glyph: None,
            recent: false,
            status: None,
        }
    }
}

/// A palette mode: see the module docs.
pub trait PaletteProvider: 'static {
    /// The field's first characters that pick this mode: `>`, `@`, or `""`
    /// for the default mode.
    fn prefix(&self) -> &'static str;
    /// The mode's name: its chip and its section's title.
    fn label(&self) -> SharedString {
        "Results".into()
    }
    /// The title of its section in the mixed list.
    fn section_title(&self) -> SharedString {
        self.label()
    }
    /// How many rows its section shows in the mixed list before "More".
    fn section_limit(&self) -> usize {
        5
    }
    /// Where its chip and, on a tie, its section go (lowest first).
    fn order(&self) -> u8 {
        50
    }
    /// Whether it has a section in the mixed list, and a chip. A mode that
    /// only re-lists what others find (Recent) has its prefix alone.
    fn listed(&self) -> bool {
        true
    }
    /// Its section stays below the ranked ones (the text search row).
    fn last(&self) -> bool {
        false
    }
    /// What the empty field says when this is the default mode.
    fn placeholder(&self) -> SharedString;
    /// What the list says when nothing matches.
    fn empty_text(&self) -> SharedString {
        "Nothing matches".into()
    }
    /// The items for `query` (the field without the prefix, trimmed), best
    /// first.
    fn search(&self, query: &str, scope: &PaletteScope, cx: &mut App) -> Task<Vec<PaletteItem>>;
    /// Run `item`. The palette has closed and the focus is back where it
    /// was.
    fn confirm(&self, item: &PaletteItem, scope: &PaletteScope, window: &mut Window, cx: &mut App);
    /// Run `item` the other way, for `Ctrl/Cmd+Enter` (the file finder opens
    /// it in a split). The same as Enter unless the mode has one.
    fn confirm_secondary(
        &self,
        item: &PaletteItem,
        scope: &PaletteScope,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.confirm(item, scope, window, cx);
    }
    /// How a recently used row is labelled.
    fn recent_label(&self) -> SharedString {
        "recently used".into()
    }
}

/// The registered providers.
#[derive(Default)]
pub struct PaletteProviders(Vec<Rc<dyn PaletteProvider>>);

impl Global for PaletteProviders {}

impl std::fmt::Debug for PaletteProviders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|p| p.prefix()))
            .finish()
    }
}

/// Add `provider`, replacing the one with its prefix.
pub fn register_provider(cx: &mut App, provider: Rc<dyn PaletteProvider>) {
    let providers = cx.default_global::<PaletteProviders>();
    providers.0.retain(|p| p.prefix() != provider.prefix());
    providers.0.push(provider);
}

/// The provider for the field's `text`, and the query: the longest
/// registered prefix `text` starts with, else the default mode, else the
/// commands (`>`).
pub fn provider_for(text: &str, cx: &App) -> Option<(Rc<dyn PaletteProvider>, String)> {
    let providers = &cx.try_global::<PaletteProviders>()?.0;
    let prefixed = providers
        .iter()
        .filter(|p| !p.prefix().is_empty() && text.starts_with(p.prefix()))
        .max_by_key(|p| p.prefix().len());
    let provider = prefixed
        .or_else(|| providers.iter().find(|p| p.prefix().is_empty()))
        .or_else(|| {
            providers
                .iter()
                .find(|p| p.prefix() == super::COMMANDS_PREFIX)
        })?;
    let query = text.strip_prefix(provider.prefix()).unwrap_or(text);
    Some((Rc::clone(provider), query.trim().to_owned()))
}

/// The registered providers in chip order.
fn ordered_providers(cx: &App) -> Vec<Rc<dyn PaletteProvider>> {
    let mut list: Vec<_> = cx
        .try_global::<PaletteProviders>()
        .map(|p| p.0.clone())
        .unwrap_or_default();
    list.retain(|p| p.listed());
    list.sort_by_key(|p| p.order());
    list
}

/// The registered non-default provider the text's first characters pick.
fn prefixed_provider(text: &str, cx: &App) -> Option<Rc<dyn PaletteProvider>> {
    cx.try_global::<PaletteProviders>()?
        .0
        .iter()
        .filter(|p| !p.prefix().is_empty() && text.starts_with(p.prefix()))
        .max_by_key(|p| p.prefix().len())
        .cloned()
}

/// The chips and what a click on one does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    /// Everything, in sections.
    All,
    /// Only the default provider (files).
    Files,
    /// Only the provider with this prefix.
    Prefix(&'static str),
}

/// How the default (unprefixed) text is searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pin {
    /// Every provider, in sections.
    All,
    /// Only the default provider.
    Files,
}

/// What a row does besides its provider's confirm.
#[derive(Clone)]
struct RowMeta {
    provider: Rc<dyn PaletteProvider>,
    /// A "More" row: where it leads.
    more: Option<Chip>,
    /// The section title shown above the row.
    header: Option<SharedString>,
}

/// Emitted by the [`Palette`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteEvent {
    /// Closed: by Esc, a click outside, or running an item.
    Closed,
}

/// The palette view. The workbench shows it over the window while open.
pub struct Palette {
    input: Entity<PromptInput>,
    scope: PaletteScope,
    provider: Option<Rc<dyn PaletteProvider>>,
    pin: Pin,
    /// Whether the list is the mixed sections.
    sectioned: bool,
    /// What the list shows, for `query`.
    items: Vec<PaletteItem>,
    meta: Vec<RowMeta>,
    query: String,
    selected: usize,
    scroll: ScrollHandle,
    searching: Option<Task<()>>,
    /// Enter pressed while a search ran: run the top row once it ends.
    pending_confirm: Option<(bool, coqo_ui::gpui::AnyWindowHandle)>,
    closed: bool,
    _events: Subscription,
}

impl std::fmt::Debug for Palette {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Palette")
            .field("query", &self.query)
            .field("items", &self.items.len())
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Palette {
    /// A palette for `scope` with `text` in its field (`>` for the
    /// commands). Focus it with [`Palette::focus`].
    pub fn new(
        scope: PaletteScope,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The default mode's placeholder: the field is empty only there.
        let placeholder: SharedString = if ordered_providers(cx).len() > 1 {
            "Search files, commands, settings and agents".into()
        } else {
            provider_for("", cx)
                .map(|(p, _)| p.placeholder())
                .unwrap_or_else(|| "Search".into())
        };
        let input = cx.new(|cx| {
            let mut input = PromptInput::new(placeholder, 1, 1, window, cx);
            input.set_capture(true);
            input
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            PromptInputEvent::Changed => this.search(cx),
            PromptInputEvent::Key(PromptKey::Up) => this.move_selection(-1, cx),
            PromptInputEvent::Key(PromptKey::Down) => this.move_selection(1, cx),
            PromptInputEvent::Key(PromptKey::Accept) | PromptInputEvent::Submit => {
                this.confirm(window, cx)
            }
            PromptInputEvent::Key(PromptKey::Dismiss) | PromptInputEvent::Cancel => {
                this.close(window, cx)
            }
            PromptInputEvent::Key(PromptKey::Complete | PromptKey::Left | PromptKey::Right)
            | PromptInputEvent::PasteImage => {}
        });
        let mut this = Self {
            input,
            scope,
            provider: None,
            pin: Pin::All,
            sectioned: false,
            items: Vec::new(),
            meta: Vec::new(),
            query: String::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            searching: None,
            pending_confirm: None,
            closed: false,
            _events: events,
        };
        this.set_text(text, window, cx);
        this
    }

    /// Put the keyboard in the field.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let focus = self.input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Whether the field has the keyboard.
    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.input
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
    }

    /// Replace the field's text (and search again).
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_text(text.to_owned(), window, cx));
        self.search(cx);
    }

    /// The field's text.
    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).text(cx)
    }

    /// What the list shows.
    #[cfg(test)]
    pub fn items(&self) -> &[PaletteItem] {
        &self.items
    }

    /// Whether a search is still running: until it ends, the list shows the
    /// results of an earlier text.
    #[cfg(test)]
    pub fn is_searching(&self) -> bool {
        self.searching.is_some()
    }

    /// The section titles of the mixed list, top to bottom.
    #[cfg(test)]
    pub fn headers(&self) -> Vec<String> {
        self.meta
            .iter()
            .filter_map(|m| m.header.as_ref().map(|h| h.to_string()))
            .collect()
    }

    /// The selected row.
    pub fn selected(&self) -> Option<&PaletteItem> {
        self.items.get(self.selected)
    }

    /// The mode's prefix (`>`, `""`), if a provider serves the text.
    #[cfg(test)]
    pub fn mode(&self) -> Option<&'static str> {
        self.provider.as_ref().map(|p| p.prefix())
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        // The text changed: an Enter for the old one no longer applies.
        self.pending_confirm = None;
        let text = self.text(cx);
        let sections = prefixed_provider(&text, cx).is_none()
            && self.pin == Pin::All
            && ordered_providers(cx).len() > 1
            && provider_for("", cx).is_some_and(|(p, _)| p.prefix().is_empty());
        self.sectioned = sections;
        if sections {
            self.search_sections(text.trim().to_owned(), cx);
            return;
        }
        let Some((provider, query)) = provider_for(&text, cx) else {
            // An earlier text's search mustn't fill the list later.
            self.searching = None;
            self.provider = None;
            self.items.clear();
            self.meta.clear();
            cx.notify();
            return;
        };
        let task = provider.search(&query, &self.scope, cx);
        self.provider = Some(Rc::clone(&provider));
        self.searching = Some(cx.spawn(async move |this, cx| {
            let items = task.await;
            this.update(cx, |this, cx| {
                this.meta = items
                    .iter()
                    .map(|_| RowMeta {
                        provider: Rc::clone(&provider),
                        more: None,
                        header: None,
                    })
                    .collect();
                this.items = items;
                this.query = query;
                this.selected = 0;
                this.scroll.scroll_to_item(0);
                this.searching = None;
                cx.notify();
            })
            .ok();
            Self::run_pending(&this, cx);
        }));
        cx.notify();
    }

    /// The default mode: every provider answers, and the sections go best
    /// match first.
    fn search_sections(&mut self, query: String, cx: &mut Context<Self>) {
        let providers = ordered_providers(cx);
        let default = provider_for("", cx).map(|(p, _)| p);
        self.provider = default;
        let tasks: Vec<_> = providers
            .into_iter()
            .map(|p| {
                let task = p.search(&query, &self.scope, cx);
                (p, task)
            })
            .collect();
        self.searching = Some(cx.spawn(async move |this, cx| {
            let mut sections = Vec::new();
            for (provider, task) in tasks {
                let items = task.await;
                if !items.is_empty() {
                    sections.push((provider, items));
                }
            }
            let score = |items: &[PaletteItem]| -> i64 {
                if query.is_empty() {
                    return 0;
                }
                items
                    .first()
                    .and_then(|i| coqo_ui::fuzzy::fuzzy(&query, &i.title))
                    .map_or(0, |(s, _)| s)
            };
            sections.sort_by_key(|(p, items)| {
                (
                    p.last(),
                    std::cmp::Reverse(if p.last() { 0 } else { score(items) }),
                    p.order(),
                )
            });
            this.update(cx, |this, cx| {
                let (mut rows, mut meta) = (Vec::new(), Vec::new());
                for (provider, mut items) in sections {
                    let limit = provider.section_limit();
                    let more = items.len() > limit;
                    items.truncate(limit);
                    let chip = if provider.prefix().is_empty() {
                        Chip::Files
                    } else {
                        Chip::Prefix(provider.prefix())
                    };
                    for (ix, item) in items.into_iter().enumerate() {
                        rows.push(item);
                        meta.push(RowMeta {
                            provider: Rc::clone(&provider),
                            more: None,
                            header: (ix == 0).then(|| provider.section_title()),
                        });
                    }
                    if more {
                        let mut item = PaletteItem::new(
                            format!("more:{}", provider.prefix()),
                            format!("More {}", provider.label().to_lowercase()),
                        );
                        item.icon = Some(Icon::ChevronRight);
                        rows.push(item);
                        meta.push(RowMeta {
                            provider: Rc::clone(&provider),
                            more: Some(chip),
                            header: None,
                        });
                    }
                }
                this.items = rows;
                this.meta = meta;
                this.query = query;
                this.selected = 0;
                this.scroll.scroll_to_item(0);
                this.searching = None;
                cx.notify();
            })
            .ok();
            Self::run_pending(&this, cx);
        }));
        cx.notify();
    }

    /// The chip the field's mode lights.
    pub fn active_chip(&self, cx: &App) -> Chip {
        let text = self.text(cx);
        if let Some(p) = prefixed_provider(&text, cx) {
            return Chip::Prefix(p.prefix());
        }
        match self.pin {
            Pin::Files => Chip::Files,
            Pin::All if ordered_providers(cx).len() > 1 => Chip::All,
            Pin::All => Chip::Files,
        }
    }

    /// Switch to a mode, keeping the query.
    pub fn switch(&mut self, chip: Chip, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let rest = match prefixed_provider(&text, cx) {
            Some(p) => text[p.prefix().len()..].to_owned(),
            None => text,
        };
        let rest = rest.trim().to_owned();
        let text = match chip {
            Chip::All => {
                self.pin = Pin::All;
                rest
            }
            Chip::Files => {
                self.pin = Pin::Files;
                rest
            }
            Chip::Prefix(prefix) => format!("{prefix}{rest}"),
        };
        self.set_text(&text, window, cx);
        self.focus(window, cx);
    }

    /// Whether the default mode is files only.
    pub fn pin(&self) -> Pin {
        self.pin
    }

    /// Set whether the default mode is files only.
    pub fn set_pin(&mut self, pin: Pin, cx: &mut Context<Self>) {
        if self.pin != pin {
            self.pin = pin;
            self.search(cx);
        }
    }

    fn move_selection(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        let n = self.items.len() as isize;
        self.selected = (self.selected as isize + by).rem_euclid(n) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    /// Select row `ix`.
    pub fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.items.len() {
            self.selected = ix;
            cx.notify();
        }
    }

    /// Run the selected item: close, then hand it to its provider.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_selected(false, window, cx);
    }

    /// Run the selected item the provider's other way (`Ctrl/Cmd+Enter`).
    pub fn confirm_secondary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_selected(true, window, cx);
    }

    /// Run the row Enter was pressed for while the search was running.
    fn run_pending(this: &coqo_ui::gpui::WeakEntity<Self>, cx: &mut coqo_ui::gpui::AsyncApp) {
        let Ok(Some((secondary, handle))) = this.update(cx, |this, _| this.pending_confirm.take())
        else {
            return;
        };
        let this = this.clone();
        cx.update_window(handle, |_, window, cx| {
            this.update(cx, |this, cx| this.run_selected(secondary, window, cx))
                .ok();
        })
        .ok();
    }

    fn run_selected(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.searching.is_some() {
            // The rows are an earlier text's: wait for the right ones.
            self.pending_confirm = Some((secondary, window.window_handle()));
            return;
        }
        let (Some(item), Some(meta)) = (
            self.selected().cloned(),
            self.meta.get(self.selected).cloned(),
        ) else {
            return;
        };
        if let Some(chip) = meta.more {
            self.switch(chip, window, cx);
            return;
        }
        let provider = meta.provider;
        let scope = self.scope.clone();
        self.close(window, cx);
        if secondary {
            provider.confirm_secondary(&item, &scope, window, cx);
        } else {
            provider.confirm(&item, &scope, window, cx);
        }
    }

    /// Close: give the focus back to where it was.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        if self.is_focused(window, cx)
            && let Some(focus) = &self.scope.focus
        {
            window.focus(focus, cx);
        }
        cx.emit(PaletteEvent::Closed);
    }
}

/// `text` with the bytes at `positions` in `color`, semibold.
fn highlighted(text: &str, positions: &[usize], color: Hsla) -> StyledText {
    let style = HighlightStyle {
        color: Some(color),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let ranges: Vec<(Range<usize>, HighlightStyle)> = positions
        .iter()
        .filter_map(|&p| {
            let len = text.get(p..)?.chars().next()?.len_utf8();
            Some((p..p + len, style))
        })
        .collect();
    StyledText::new(text.to_owned()).with_highlights(ranges)
}

impl Palette {
    fn render_row(
        &self,
        ix: usize,
        item: &PaletteItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let selected = ix == self.selected;
        let recent_label = self
            .meta
            .get(ix)
            .map_or_else(|| "recently used".into(), |m| m.provider.recent_label());
        let more = self.meta.get(ix).is_some_and(|m| m.more.is_some());
        div()
            .id(("palette-item", ix))
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(m.row_height)
            .px(m.row_pad_x)
            .rounded(px(7.))
            .whitespace_nowrap()
            .cursor_pointer()
            .when(selected, |row| row.bg(p.surface_selected.hsla()))
            .when(!selected, |row| {
                row.hover(|row| row.bg(p.surface_strong.hsla()))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(ix, cx);
                this.confirm(window, cx);
            }))
            .children(
                item.status
                    .map(|state| crate::chat::agent_dot(state, ("palette-dot", ix), cx)),
            )
            .children(item.icon.map(|i| icon(i, px(14.), p.text_muted.hsla())))
            .children(
                item.glyph
                    .as_ref()
                    .map(|name| crate::files::glyph::render(name, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_baseline()
                    .gap(px(6.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .children(item.prefix.clone().map(|prefix| {
                        div()
                            .flex_none()
                            .text_color(p.text_subtle.hsla())
                            .child(SharedString::from(format!("{prefix}:")))
                    }))
                    .child(
                        div()
                            .text_color(if more { p.text_muted } else { p.text }.hsla())
                            .child(highlighted(&item.title, &item.highlights, p.sage.hsla())),
                    )
                    .children(item.detail.clone().map(|detail| {
                        div()
                            .min_w_0()
                            .text_size(m.text_sm)
                            .text_color(p.text_subtle.hsla())
                            .child(detail)
                    })),
            )
            .when(item.recent, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(recent_label),
                )
            })
            .children(item.keys.clone().map(|keys| kbd(keys, cx).flex_none()))
    }
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let mut rows = Vec::new();
        for (ix, item) in self.items.iter().enumerate() {
            if let Some(title) = self.meta.get(ix).and_then(|m| m.header.clone()) {
                rows.push(
                    div()
                        .id(("palette-section", ix))
                        .test_support()
                        .flex_none()
                        .px(px(8.))
                        .pt(px(if ix == 0 { 2. } else { 8. }))
                        .pb(px(2.))
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(title)
                        .into_any_element(),
                );
            }
            rows.push(self.render_row(ix, item, cx).into_any_element());
        }
        let active = self.active_chip(cx);
        let chips: Vec<_> = {
            let mut chips = Vec::new();
            let providers = ordered_providers(cx);
            if providers.len() > 1 {
                chips.push((Chip::All, SharedString::from("All")));
            }
            for provider in providers {
                let chip = if provider.prefix().is_empty() {
                    Chip::Files
                } else {
                    Chip::Prefix(provider.prefix())
                };
                chips.push((chip, provider.label()));
            }
            chips
                .into_iter()
                .map(|(chip, label)| {
                    let on = chip == active;
                    div()
                        .id(SharedString::from(format!(
                            "palette-chip-{}",
                            label.to_lowercase()
                        )))
                        .test_support()
                        .cursor_pointer()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(m.control_height_sm)
                        .px(px(9.))
                        .rounded_full()
                        .text_size(px(12.))
                        .when(on, |c| {
                            c.bg(p.surface_selected.hsla()).text_color(p.text.hsla())
                        })
                        .when(!on, |c| {
                            c.text_color(p.text_muted.hsla())
                                .hover(|c| c.bg(p.surface_strong.hsla()))
                        })
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.switch(chip, window, cx)),
                        )
                        .child(label)
                        .into_any_element()
                })
                .collect()
        };
        let chip_row = (!chips.is_empty()).then(|| {
            div()
                .id("palette-chips")
                .test_support()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .py(px(5.))
                .border_b_1()
                .border_color(p.border.hsla())
                .children(chips)
        });
        let nothing = self.items.is_empty() && self.searching.is_none();
        let empty_text = self
            .provider
            .as_ref()
            .filter(|_| !self.sectioned)
            .map(|p| p.empty_text())
            .unwrap_or_else(|| "Nothing matches".into());

        let field = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(m.header_height)
            .px(px(12.))
            .border_b_1()
            .border_color(p.border.hsla())
            .text_size(m.text_md)
            .child(icon(Icon::Search, px(14.), p.text_muted.hsla()))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(self.input.clone()),
            );

        let list = div()
            .id("palette-list")
            .test_support()
            .flex()
            .flex_col()
            .p(px(4.))
            .max_h(px(LIST_MAX))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(rows)
            .when(nothing, |list| {
                list.child(
                    div()
                        .id("palette-empty")
                        .test_support()
                        .flex_none()
                        .px(px(10.))
                        .py(px(12.))
                        .text_color(p.text_subtle.hsla())
                        .child(empty_text),
                )
            });

        // Problems with the user's keybindings, so they aren't only in the log.
        let problems = cx
            .try_global::<super::CommandRegistry>()
            .map_or(0, |r| r.last_problems().len());
        let problems = (problems > 0).then(|| {
            let what = if problems == 1 { "problem" } else { "problems" };
            div()
                .id("palette-problems")
                .test_support()
                .px(px(14.))
                .py(px(6.))
                .border_t_1()
                .border_color(p.border.hsla())
                .text_size(m.text_xs)
                .text_color(p.sand.hsla())
                .child(SharedString::from(format!(
                    "{} has {problems} {what}; Coqo's log lists them",
                    super::keyfile::FILE_NAME
                )))
        });

        let card = popup("command-palette", cx)
            .when_some(coqo_ui::popup::room(48., cx), |d, h| d.max_h(h))
            .test_support()
            .key_context(KEY_CONTEXT)
            .occlude()
            .w_full()
            .max_w(px(MAX_WIDTH))
            .min_w(px(MIN_WIDTH))
            .text_size(m.text_sm)
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close(window, cx)))
            // Before the field, which would take it as a submit.
            .capture_action(cx.listener(|this, enter: &InputEnter, window, cx| {
                if enter.secondary && !enter.shift {
                    cx.stop_propagation();
                    this.confirm_secondary(window, cx);
                }
            }))
            .children(chip_row)
            .child(field)
            .child(list)
            .children(problems);

        // The workbench places it under the top bar's command search, as
        // wide as the search.
        card
    }
}
