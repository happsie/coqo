// SPDX-License-Identifier: Apache-2.0

//! The Settings tab (design board 8, `docs/design/settings.md`).
//!
//! A section list on the left and the chosen section on the right. The
//! sections are what mods contribute to the settings schema
//! (`settings/get`), rendered generically: a switch for a boolean, a
//! segmented choice for an enum, a text field for text, numbers and lists.
//! A scope switch at the top edits the user's `settings.toml` or the
//! window's workspace's `.coqo/settings.toml`.
//!
//! **Pages of their own** (the keyboard shortcuts editor, #354) join the
//! section list through [`register_page`]: an id, a title, an order and a
//! function that builds the page's view. Registering the same id again
//! replaces it. The "Keyboard shortcuts" page ([`KEYBOARD_PAGE`]) is
//! registered like this by `settings::keybindings`:
//!
//! ```ignore
//! settings::page::register_page(cx, CustomPage::new(
//!     settings::page::KEYBOARD_PAGE, "Keyboard shortcuts", 900,
//!     |window, cx| cx.new(|cx| KeymapEditor::new(window, cx)).into(),
//! ));
//! ```
//!
//! "Open settings" in the palette and `Ctrl/Cmd+,` open the tab, or bring
//! it forward; [`OpenSettingsAt`] opens it at a section.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use coqo_protocol::methods::settings::{
    FieldInfo, FieldKind, FieldScope, FileSettings, GetResult, SectionInfo,
};
use coqo_protocol::methods::workspace::{WorkspaceId, WorkspaceInfo};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem, register_tab_kind},
    gpui::{
        AnyElement, AnyView, App, AppContext as _, Bounds, Context, DragMoveEvent, Entity,
        FocusHandle, Focusable as _, FontWeight, Global, InteractiveElement as _, IntoElement,
        ParentElement as _, Pixels, Render, ScrollHandle, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window,
        canvas, deferred, div, prelude::FluentBuilder as _, px,
    },
    input::{PromptInput, PromptInputEvent},
    popup::popup,
    resize::{Axis, edge},
    widgets::{Icon, TestSupportExt as _, icon, panel, raised, tooltip},
};
use serde_json::Value;

use super::{Settings, fonts, get, set};
use crate::{
    resize::{PanelSize, Spec},
    workspace::Workspaces,
};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

/// The Settings tab's kind. Persisted: never change it.
pub const KIND: &str = "settings";

/// The id of the keyboard shortcuts page in the section list.
pub const KEYBOARD_PAGE: &str = "keyboard";

coqo_ui::gpui::actions!(
    settings,
    [
        /// Open the Settings tab, or bring it forward.
        OpenSettings,
    ]
);

/// Open the Settings tab at a section (a schema section's id, or a
/// [`CustomPage`]'s).
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = settings, no_json)]
pub struct OpenSettingsAt {
    pub section: SharedString,
}

#[cfg(target_os = "macos")]
const OPEN_KEY: &str = "cmd-,";
#[cfg(not(target_os = "macos"))]
const OPEN_KEY: &str = "ctrl-,";

/// Register the tab kind, the command and its key, the keyboard
/// shortcuts page and the Code hosts page. Called by `shell::init`.
pub fn init(cx: &mut App) {
    crate::commands::register(
        cx,
        [crate::commands::Command::new(
            "settings.open",
            "Open settings",
            "Preferences",
            OpenSettings,
        )
        .key(OPEN_KEY)],
    );
    register_tab_kind(cx, KIND, |_, window, cx| Some(new(window, cx)));
    super::keybindings::register(cx);
    super::about::register(cx);
    super::code_hosts::register(cx);
    super::language_servers::register(cx);
    super::mods::register(cx);
    crate::themes::page::register(cx);
    super::palette::init(cx);
}

/// A new Settings tab.
pub fn new(window: &mut Window, cx: &mut App) -> AnyTab {
    AnyTab::new(cx.new(|cx| SettingsPage::new(window, cx)))
}

// ---- pages of their own -----------------------------------------------------

/// Builds a [`CustomPage`]'s view.
pub type BuildPage = Rc<dyn Fn(&mut Window, &mut App) -> AnyView>;

/// A page of the section list that is not a schema section: it renders
/// itself.
#[derive(Clone)]
pub struct CustomPage {
    /// Unique among the pages and the schema's sections.
    pub id: SharedString,
    /// The title in the section list.
    pub title: SharedString,
    /// Where it goes among the schema's sections: those have the order their
    /// mods gave them (Appearance 10, Files 20, Claude Code 30; 1000 for one
    /// without), lowest first.
    pub order: i32,
    /// Builds its view, once per Settings tab.
    pub build: BuildPage,
}

impl std::fmt::Debug for CustomPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomPage")
            .field("id", &self.id)
            .field("order", &self.order)
            .finish_non_exhaustive()
    }
}

impl CustomPage {
    /// A page `id` titled `title` at `order`, built by `build`.
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        order: i32,
        build: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            order,
            build: Rc::new(build),
        }
    }
}

#[derive(Default)]
struct CustomPages(Vec<CustomPage>);
impl Global for CustomPages {}

/// Add `page` to the section list, replacing a page with the same id.
pub fn register_page(cx: &mut App, page: CustomPage) {
    let pages = &mut cx.default_global::<CustomPages>().0;
    pages.retain(|p| p.id != page.id);
    pages.push(page);
}

/// How long a text field waits after the last keystroke to save.
/// How tall a multi-line text field is: from this many rows ...
const TEXT_MIN_ROWS: usize = 4;
/// ... to this many, then it scrolls.
const TEXT_MAX_ROWS: usize = 12;

pub(super) const SAVE_PAUSE: std::time::Duration = std::time::Duration::from_millis(700);

/// A single-line field's width (text, numbers, lists, the font family) ...
const FIELD_WIDTH: f32 = 260.;
/// ... which it gives up, down to this, to a narrow column's titles.
pub(super) const FIELD_MIN: f32 = 160.;
/// The least a row's title keeps beside its control; a longer title is
/// truncated, and its tooltip then says it whole.
pub(super) const TITLE_MIN: f32 = 120.;
/// The gap between a row's title, its reset icon and its control.
const ROW_GAP: f32 = 8.;
/// The reset icon's size.
const RESET_SIZE: f32 = 22.;
/// The narrowest a column of sections may be: a row's title at its least,
/// the reset icon and the narrowest single-line field (the widest control
/// at its least), with their gaps.
pub(super) const COLUMN_MIN: f32 = TITLE_MIN + ROW_GAP + RESET_SIZE + ROW_GAP + FIELD_MIN;
/// The gap between the two columns.
const COLUMN_GAP: f32 = 28.;
/// The sections panel's padding.
const PANEL_PAD: f32 = 18.;
/// The main column's width from which the page has two columns: two of
/// [`COLUMN_MIN`], the gap and the panel's padding (700 px; a 1440 px
/// window's main column is about 740).
pub(super) const TWO_COLUMNS_FROM: f32 = 2. * COLUMN_MIN + COLUMN_GAP + 2. * PANEL_PAD;

/// The section order of a schema section without one.
const DEFAULT_ORDER: i32 = 1000;

/// What the Settings tab's section list holds.
#[derive(Clone, Debug, PartialEq)]
pub enum NavEntry {
    /// A schema section.
    Section {
        id: SharedString,
        title: SharedString,
    },
    /// A page of its own.
    Page {
        id: SharedString,
        title: SharedString,
    },
}

impl NavEntry {
    /// The entry's id.
    pub fn id(&self) -> &SharedString {
        match self {
            NavEntry::Section { id, .. } | NavEntry::Page { id, .. } => id,
        }
    }

    fn title(&self) -> &SharedString {
        match self {
            NavEntry::Section { title, .. } | NavEntry::Page { title, .. } => title,
        }
    }
}

/// The section list: the schema's sections in the daemon's order, with the
/// custom pages placed among them by their order (a section without one
/// ranks as [`DEFAULT_ORDER`]). A section with the id of a custom page is
/// not listed: the page owns the entry.
pub fn nav_entries(snapshot: Option<&GetResult>, cx: &App) -> Vec<NavEntry> {
    let mut entries: Vec<(i32, usize, NavEntry)> = Vec::new();
    let pages = cx.try_global::<CustomPages>();
    if let Some(s) = snapshot {
        for (ix, section) in s.sections.iter().enumerate() {
            // A custom page with the section's id owns the entry.
            if pages.is_some_and(|p| p.0.iter().any(|page| page.id.as_ref() == section.id)) {
                continue;
            }
            entries.push((
                section.order.unwrap_or(DEFAULT_ORDER),
                ix,
                NavEntry::Section {
                    id: section.id.clone().into(),
                    title: section.title.clone().into(),
                },
            ));
        }
    }
    if let Some(pages) = pages {
        for (ix, page) in pages.0.iter().enumerate() {
            entries.push((
                page.order,
                usize::MAX / 2 + ix,
                NavEntry::Page {
                    id: page.id.clone(),
                    title: page.title.clone(),
                },
            ));
        }
    }
    entries.sort_by_key(|(order, ix, _)| (*order, *ix));
    entries.into_iter().map(|(_, _, e)| e).collect()
}

// ---- the tab --------------------------------------------------------------

/// Which file the page edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The user's `settings.toml`.
    User,
    /// The window's workspace's `.coqo/settings.toml`.
    Workspace,
}

/// The Settings tab. See the module docs.
/// The section list's width: kept in the workspace state, 160 to 420, 240 by
/// default.
pub const NAV_WIDTH: Spec = Spec {
    key: "ui.settings.nav_width",
    default: 240.,
    min: 160.,
    max: 420.,
};

/// The width of the section list's resize handle, and its drag payload.
const NAV_GRIP: Pixels = px(10.);

#[derive(Clone, Copy, Debug)]
struct DraggedNavEdge;

pub struct SettingsPage {
    focus: FocusHandle,
    nav_width: PanelSize,
    selected: Option<SharedString>,
    scope: Scope,
    workspaces: Option<Entity<Workspaces>>,
    /// Text fields by (file written, key): the user's file or a workspace's.
    inputs: HashMap<(Option<WorkspaceId>, String), Entity<PromptInput>>,
    /// What a text field holds that is not a valid value, by key.
    input_errors: HashMap<String, String>,
    /// Built custom pages, by id.
    pages: HashMap<SharedString, AnyView>,
    /// A text field's save, waiting for the typing to pause, by (file, key).
    typing: HashMap<(Option<WorkspaceId>, String), PendingSave>,
    /// The installed font families, read on first use (#594).
    families: Option<Rc<fonts::Families>>,
    /// The font list is being read.
    families_loading: bool,
    /// The open font family dropdown.
    font_pick: Option<FontPick>,
    /// The multi-line settings opened for editing, by key.
    open_text: HashSet<String>,
    /// The page's scroll, and where each section starts in it.
    scroll: ScrollHandle,
    /// The section the list asked to show; the page scrolls to it once it is
    /// laid out (a section's `canvas` does it while painting).
    scroll_pending: Rc<RefCell<Option<SharedString>>>,
    /// The main column's width, measured while painting.
    avail: Rc<Cell<f32>>,
    /// How often a section looked for its scroll range.
    seek_tries: Rc<Cell<u8>>,
    /// Where each section is on screen, from the last paint (scroll-spy).
    places: Rc<RefCell<HashMap<SharedString, Place>>>,
    /// The section in view, as the scroll-spy last found it.
    spied: Rc<RefCell<Option<SharedString>>>,
    /// The section the list scrolled to, and the scroll offset that left:
    /// it stays highlighted until the page scrolls from there.
    held: Rc<RefCell<Option<(SharedString, Pixels)>>>,
    /// The entry the section list highlights, as last rendered.
    highlighted: Option<SharedString>,
    /// The rows whose title doesn't fit beside its control, by key.
    clipped: Rc<RefCell<HashSet<String>>>,
    _subscriptions: Vec<Subscription>,
}

/// A text field's save that waits for the typing to pause. It remembers the
/// file it is for, so a scope or workspace change meanwhile can't redirect it.
struct PendingSave {
    kind: FieldKind,
    input: WeakEntity<PromptInput>,
    _timer: Task<()>,
}

/// Save what the fields of `pending` hold, now (the page is closing).
fn flush(pending: HashMap<(Option<WorkspaceId>, String), PendingSave>, cx: &mut App) {
    for ((target, key), save) in pending {
        let Some(input) = save.input.upgrade() else {
            continue;
        };
        let text = input.read(cx).text(cx);
        let Ok(value) = parse_text(save.kind, &text) else {
            continue;
        };
        let unchanged = get(cx).snapshot().is_some_and(|snapshot| {
            let file = match &target {
                None => Some(&snapshot.user),
                Some(w) => snapshot.workspace(w),
            };
            file.and_then(|f| f.values.get(&key)) == Some(&value)
        });
        if !unchanged {
            set(cx, &key, Some(value), target);
        }
    }
}

/// An open font family dropdown.
struct FontPick {
    key: String,
    query: Entity<PromptInput>,
    show_all: bool,
    _typing: Subscription,
}

impl std::fmt::Debug for SettingsPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsPage")
            .field("selected", &self.selected)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl SettingsPage {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![cx.observe_global::<Settings>(|_, cx| cx.notify())];
        let workspaces = Workspaces::for_window(window, cx);
        if let Some(w) = &workspaces {
            subscriptions.push(cx.observe(w, |_, _, cx| cx.notify()));
        }
        if let Some(sync) = super::SettingsSync::global(cx) {
            sync.update(cx, |sync, cx| sync.fetch(cx));
        }
        // Closing the tab must not lose an edit still waiting for its pause.
        subscriptions.push(cx.on_release(|this, cx| flush(std::mem::take(&mut this.typing), cx)));
        Self {
            focus: cx.focus_handle(),
            nav_width: PanelSize::load(&NAV_WIDTH, window, cx),
            selected: None,
            scope: Scope::User,
            workspaces,
            inputs: HashMap::new(),
            input_errors: HashMap::new(),
            pages: HashMap::new(),
            typing: HashMap::new(),
            families: None,
            families_loading: false,
            font_pick: None,
            open_text: HashSet::new(),
            scroll: ScrollHandle::new(),
            scroll_pending: Rc::new(RefCell::new(None)),
            avail: Rc::new(Cell::new(0.)),
            seek_tries: Rc::new(Cell::new(0)),
            places: Rc::new(RefCell::new(HashMap::new())),
            spied: Rc::new(RefCell::new(None)),
            held: Rc::new(RefCell::new(None)),
            highlighted: None,
            clipped: Rc::new(RefCell::new(HashSet::new())),
            _subscriptions: subscriptions,
        }
    }

    /// The section shown.
    pub fn selected(&self, cx: &App) -> Option<SharedString> {
        let entries = nav_entries(get(cx).snapshot(), cx);
        self.selected
            .clone()
            .filter(|s| entries.iter().any(|e| e.id() == s))
            .or_else(|| entries.first().map(|e| e.id().clone()))
    }

    /// The entry the section list highlights: the page of its own shown,
    /// or the section in view.
    #[cfg(test)]
    pub(super) fn highlighted(&self) -> Option<SharedString> {
        self.highlighted.clone()
    }

    /// Show section `id`.
    pub fn select(&mut self, id: impl Into<SharedString>, cx: &mut Context<Self>) {
        let id = id.into();
        self.selected = Some(id.clone());
        *self.scroll_pending.borrow_mut() = Some(id);
        cx.notify();
    }

    /// A page for screenshots, without a window's workspaces.
    #[cfg(test)]
    pub fn new_for_tests(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut page = Self::new(window, cx);
        page.workspaces = None;
        page
    }

    /// Which file the page edits.
    #[cfg(test)]
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Edit the user's file or the workspace's.
    pub fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.scope = scope;
        cx.notify();
    }

    fn workspace(&self, cx: &App) -> Option<WorkspaceInfo> {
        self.workspaces.as_ref()?.read(cx).current().cloned()
    }

    /// The workspace the page writes to: `None` for the user's file.
    fn target(&self, cx: &App) -> Option<WorkspaceId> {
        match self.scope {
            Scope::User => None,
            Scope::Workspace => self.workspace(cx).map(|w| w.id),
        }
    }

    /// Save a text field's `text` as `key`'s value, if it is one.
    fn commit(
        &mut self,
        target: Option<WorkspaceId>,
        key: &str,
        kind: FieldKind,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        match parse_text(kind, text) {
            Ok(value) => {
                if self.input_errors.remove(key).is_some() {
                    cx.notify();
                }
                let file = self.file_of(target.as_ref(), cx);
                if file.as_ref().and_then(|f| f.values.get(key)) != Some(&value) {
                    self.input_errors.remove(key);
                    set(cx, key, Some(value), target);
                    cx.notify();
                }
            }
            Err(e) => {
                self.input_errors.insert(key.to_owned(), e);
                cx.notify();
            }
        }
    }

    /// The file of `target` (`None`: the user's), as the daemon last sent it.
    fn file_of(&self, target: Option<&WorkspaceId>, cx: &App) -> Option<FileSettings> {
        let settings = get(cx);
        let snapshot = settings.snapshot()?;
        match target {
            None => Some(snapshot.user.clone()),
            Some(w) => snapshot.workspace(w).cloned(),
        }
    }

    fn write(&mut self, key: &str, value: Option<Value>, cx: &mut Context<Self>) {
        self.input_errors.remove(key);
        let target = self.target(cx);
        set(cx, key, value, target);
        cx.notify();
    }

    /// The field's text input for the current scope, made on first use.
    fn input(
        &mut self,
        field: &FieldInfo,
        current: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<PromptInput> {
        let target = self.target(cx);
        let slot = (target.clone(), field.key.clone());
        let text = value_text(current);
        if let Some(input) = self.inputs.get(&slot) {
            // Follow the file (a reset, a hand edit, another window) unless
            // the user is in the middle of an edit.
            let editing = self.typing.contains_key(&slot)
                || self.input_errors.contains_key(&field.key)
                || input.focus_handle(cx).contains_focused(window, cx);
            if !editing && input.read(cx).text(cx) != text {
                input.update(cx, |input, cx| input.set_text(text, window, cx));
            }
            return input.clone();
        }
        let placeholder = match field.kind {
            FieldKind::StringList => "Comma-separated",
            FieldKind::Integer | FieldKind::Number => "A number",
            _ => "",
        };
        let kind = field.kind;
        let input = cx.new(|cx| {
            let mut input = if kind == FieldKind::Text {
                // A text area: Enter is a newline, and it grows to a point.
                let mut input =
                    PromptInput::new(placeholder, TEXT_MIN_ROWS, TEXT_MAX_ROWS, window, cx);
                input.set_submit_on_enter(false, cx);
                input
            } else {
                PromptInput::new(placeholder, 1, 1, window, cx)
            };
            input.set_text(text, window, cx);
            input
        });
        let key = field.key.clone();
        let sub = cx.subscribe(&input, move |this, input, event: &PromptInputEvent, cx| {
            // The file this field was made for, whatever the page shows now.
            let slot = (target.clone(), key.clone());
            match event {
                PromptInputEvent::Submit => {
                    this.typing.remove(&slot);
                    this.commit(target.clone(), &key, kind, &input.read(cx).text(cx), cx);
                }
                // Saved once the typing pauses.
                PromptInputEvent::Changed => {
                    let waiting = slot.clone();
                    let weak = input.downgrade();
                    let pause = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(SAVE_PAUSE).await;
                        let Some(input) = weak.upgrade() else {
                            return;
                        };
                        let text = cx.update(|cx| input.read(cx).text(cx));
                        this.update(cx, |this, cx| {
                            this.typing.remove(&waiting);
                            this.commit(waiting.0.clone(), &waiting.1, kind, &text, cx);
                        })
                        .ok();
                    });
                    this.typing.insert(
                        slot,
                        PendingSave {
                            kind,
                            input: input.downgrade(),
                            _timer: pause,
                        },
                    );
                }
                _ => {}
            }
        });
        self._subscriptions.push(sub);
        self.inputs.insert(slot, input.clone());
        input
    }

    /// The view of custom page `id`, once it was shown.
    #[cfg(test)]
    pub fn custom_page_view(&self, id: &str) -> Option<AnyView> {
        self.pages.get(id).cloned()
    }

    /// The text input made for `key` for the workspace's file.
    #[cfg(test)]
    pub(super) fn workspace_input_for(&self, key: &str) -> Option<Entity<PromptInput>> {
        self.inputs
            .iter()
            .find(|((target, k), _)| target.is_some() && k == key)
            .map(|(_, input)| input.clone())
    }

    /// The text input made for `key` in the user's scope.
    #[cfg(test)]
    pub(super) fn input_for(&self, key: &str) -> Option<Entity<PromptInput>> {
        self.inputs.get(&(None, key.to_owned())).cloned()
    }

    fn custom_page(
        &mut self,
        id: &SharedString,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyView> {
        if let Some(view) = self.pages.get(id) {
            return Some(view.clone());
        }
        let build = cx
            .try_global::<CustomPages>()?
            .0
            .iter()
            .find(|p| &p.id == id)?
            .build
            .clone();
        let view = build(window, cx);
        self.pages.insert(id.clone(), view.clone());
        Some(view)
    }
}

impl TabItem for SettingsPage {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        "Settings".into()
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::Settings)
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(KIND.into())
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

// ---- values -----------------------------------------------------------------

/// A value as its text field shows it.
pub fn value_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A text field's text as a value of `kind`.
pub fn parse_text(kind: FieldKind, text: &str) -> Result<Value, String> {
    // Outer whitespace goes; a Text value keeps its inner newlines.
    let text = text.trim();
    match kind {
        FieldKind::Integer => text
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| "Enter a whole number.".to_owned()),
        FieldKind::Number => text
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .ok_or_else(|| "Enter a number.".to_owned()),
        FieldKind::StringList => Ok(Value::Array(
            text.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| Value::String(s.to_owned()))
                .collect(),
        )),
        FieldKind::Boolean => match text {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err("Enter true or false.".to_owned()),
        },
        FieldKind::String | FieldKind::Text | FieldKind::Enum => Ok(Value::String(text.to_owned())),
    }
}

/// "system" → "System", "on-save" → "On save".
pub fn choice_label(value: &str) -> String {
    let text = value.replace(['-', '_'], " ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

// ---- rendering ----------------------------------------------------------------

/// A switch: a 42 × 24 track, the knob right and sage when on (board 8).
pub(crate) fn switch(id: SharedString, on: bool, cx: &App) -> gpui::Stateful<gpui::Div> {
    let p = &cx.tokens().palette;
    div()
        .id(id)
        .relative()
        .w(px(42.))
        .h(px(24.))
        .flex_none()
        .rounded(px(12.))
        .cursor_pointer()
        .bg(if on {
            p.sage.hsla()
        } else {
            p.border_strong.hsla()
        })
        .child(
            div()
                .absolute()
                .top(px(3.))
                .when(on, |k| k.right(px(3.)))
                .when(!on, |k| k.left(px(3.)))
                .size(px(18.))
                .rounded_full()
                .bg(if on {
                    p.ground.hsla()
                } else {
                    p.text_muted.hsla()
                }),
        )
}

/// A segmented choice's frame: an inset track (board 8's "Mode"), on a
/// card; [`segmented_on_ground`] off one.
pub(crate) fn segmented(cx: &App) -> gpui::Div {
    segmented_track(cx.tokens().palette.ground, cx)
}

fn segmented_on_ground(cx: &App) -> gpui::Div {
    segmented_track(cx.tokens().palette.panel, cx)
}

fn segmented_track(fill: coqo_ui::Rgb, _cx: &App) -> gpui::Div {
    let p = fill;
    div()
        .flex()
        .flex_wrap()
        .p(px(3.))
        .gap(px(2.))
        .rounded(px(12.))
        .bg(p.hsla())
}

pub(crate) fn segment(
    id: SharedString,
    label: String,
    selected: bool,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let t = cx.tokens();
    let p = &t.palette;
    let base = div()
        .px(px(12.))
        .py(px(5.))
        .rounded(px(9.))
        .text_size(t.metrics.text_sm)
        .cursor_pointer();
    let base = if selected {
        raised(base, cx).text_color(p.text.hsla())
    } else {
        base.border_1()
            .border_color(gpui::transparent_black())
            .text_color(p.text_muted.hsla())
    };
    base.id(id).child(label)
}

fn problem_banner(
    id: &'static str,
    lines: Vec<String>,
    note: Option<&str>,
    cx: &App,
) -> AnyElement {
    let t = cx.tokens();
    let p = &t.palette;
    div()
        .id(id)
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
        .text_size(t.metrics.text_sm)
        .text_color(p.text.hsla())
        .children(lines.into_iter().map(|l| div().child(l)))
        .when_some(note, |d, note| {
            d.child(div().text_color(p.text_muted.hsla()).child(note.to_owned()))
        })
        .into_any_element()
}

impl SettingsPage {
    fn render_nav(
        &self,
        entries: &[NavEntry],
        selected: Option<&SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let item = |entry: &NavEntry, cx: &mut Context<Self>| {
            let t = cx.tokens();
            let p = &t.palette;
            let id = entry.id().clone();
            let on = selected == Some(&id);
            let base = div()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(10.))
                .text_size(t.metrics.text_md)
                .cursor_pointer();
            let base = if on {
                raised(base, cx)
                    .text_color(p.text.hsla())
                    .font_weight(FontWeight::SEMIBOLD)
            } else {
                base.border_1()
                    .border_color(gpui::transparent_black())
                    .text_color(p.text_muted.hsla())
            };
            base.id(SharedString::from(format!("settings-nav-{id}")))
                .test_support()
                .child(entry.title().clone())
                .on_click(cx.listener(move |this, _, _, cx| this.select(id.clone(), cx)))
                .into_any_element()
        };
        let sections: Vec<AnyElement> = entries
            .iter()
            .filter(|e| matches!(e, NavEntry::Section { .. }))
            .map(|e| item(e, cx))
            .collect();
        let pages: Vec<AnyElement> = entries
            .iter()
            .filter(|e| matches!(e, NavEntry::Page { .. }))
            .map(|e| item(e, cx))
            .collect();
        let has_both = !sections.is_empty() && !pages.is_empty();
        let t = cx.tokens();
        let p = &t.palette;
        panel(p.panel, cx)
            .w(self.nav_width.get())
            .flex_none()
            .h_full()
            .px(px(10.))
            .py(px(14.))
            .gap(px(2.))
            .child(
                div()
                    .px(px(10.))
                    .pt(px(4.))
                    .pb(px(12.))
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text.hsla())
                    .child("Settings"),
            )
            // The sections scroll when the window is too short for them.
            // Pages of their own come below a divider.
            .child(
                div()
                    .id("settings-nav-list")
                    .test_support()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(px(2.))
                    .overflow_y_scroll()
                    .children(sections)
                    .when(has_both, |d| {
                        d.child(
                            div()
                                .id("settings-nav-divider")
                                .test_support()
                                .my(px(6.))
                                .mx(px(10.))
                                .h(px(1.))
                                .flex_none()
                                .bg(p.border.hsla()),
                        )
                    })
                    .children(pages),
            )
            .into_any_element()
    }

    /// The segmented User / Workspace switch.
    fn render_scope(
        &self,
        workspace: Option<&WorkspaceInfo>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let user = segment(
            "settings-scope-user".into(),
            "User".into(),
            self.scope == Scope::User,
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| this.set_scope(Scope::User, cx)))
        .test_support();
        let ws_label = match workspace {
            Some(w) => format!("Workspace · {}", w.name),
            None => "Workspace".to_owned(),
        };
        let ws = segment(
            "settings-scope-workspace".into(),
            ws_label,
            self.scope == Scope::Workspace,
            cx,
        )
        .tooltip(|_, cx| tooltip("Workspace overrides are stored in .coqo/settings.toml", cx))
        .when(workspace.is_some(), |s| {
            s.on_click(cx.listener(|this, _, _, cx| this.set_scope(Scope::Workspace, cx)))
        })
        .when(workspace.is_none(), |s| s.opacity(0.5).cursor_default())
        .test_support();
        segmented_on_ground(cx)
            .child(user)
            .child(ws)
            .into_any_element()
    }

    /// The font family dropdown: a one-line button and, when open, a
    /// searchable list of the installed families (#594).
    fn render_font_control(
        &mut self,
        key: &str,
        current: &Value,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let loading = self.families.is_none();
        if loading && !self.families_loading {
            // Listing the fonts loads each one: not on the UI thread.
            self.families_loading = true;
            let text_system = cx.text_system().clone();
            cx.spawn(async move |this, cx| {
                let found = cx
                    .background_spawn(async move { fonts::Families::installed(&text_system) })
                    .await;
                this.update(cx, |this, cx| {
                    this.families = Some(Rc::new(found));
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        let families = self.families.clone().unwrap_or_default();
        let value = current.as_str().unwrap_or_default().trim().to_owned();
        let missing = !loading
            && !value.is_empty()
            && !families
                .mono
                .iter()
                .chain(&families.other)
                .any(|f| *f == value);
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let label = if value.is_empty() {
            "Editor font".to_owned()
        } else {
            value.clone()
        };
        let open = self.font_pick.as_ref().is_some_and(|f| f.key == key);
        let toggle_key = key.to_owned();
        let button = div()
            .id(SharedString::from(format!("setting-{key}")))
            .test_support()
            .w_full()
            .px(px(10.))
            .py(px(5.))
            .rounded(px(9.))
            .bg(p.ground.hsla())
            .text_size(m.text_sm)
            .cursor_pointer()
            .flex()
            .justify_between()
            .gap(px(8.))
            .text_color(if missing {
                p.rose.hsla()
            } else {
                p.text.hsla()
            })
            .when(missing, |d| {
                d.tooltip(|_, cx| tooltip("This font is not installed on this computer.", cx))
            })
            .child(div().truncate().child(label))
            .child(
                div()
                    .text_color(p.text_subtle.hsla())
                    .child(if open { "▴" } else { "▾" }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.font_pick.as_ref().is_some_and(|f| f.key == toggle_key) {
                    this.font_pick = None;
                } else {
                    this.open_fonts(&toggle_key, window, cx);
                }
                cx.notify();
            }));
        // The slot is the row's flex item: it gives up width to a narrow
        // column's title, as a text field does.
        let mut slot = div()
            .relative()
            .flex_shrink(1.)
            .w(px(FIELD_WIDTH))
            .min_w(px(FIELD_MIN))
            .child(button);
        if let Some(pick) = self.font_pick.as_ref().filter(|f| f.key == key) {
            let query = pick.query.read(cx).text(cx);
            let rows: Vec<AnyElement> = fonts::choices(&families, &value, &query, pick.show_all)
                .into_iter()
                .enumerate()
                .map(|(ix, choice)| {
                    let name = choice.name.clone();
                    let key = key.to_owned();
                    let chosen = choice.name == value;
                    div()
                        .id(SharedString::from(format!("font-choice-{ix}")))
                        .test_support()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(8.))
                        .truncate()
                        .cursor_pointer()
                        .text_color(if choice.missing {
                            p.rose.hsla()
                        } else {
                            p.text.hsla()
                        })
                        .when(chosen, |d| d.bg(p.surface_selected.hsla()))
                        .hover(|s| s.bg(p.surface_selected.hsla()))
                        .when(choice.missing, |d| {
                            d.tooltip(|_, cx| {
                                tooltip("Not installed on this computer; kept as your choice.", cx)
                            })
                        })
                        .child(choice.name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.font_pick = None;
                            this.write(&key, Some(Value::String(name.clone())), cx);
                        }))
                        .into_any_element()
                })
                .collect();
            let empty = rows.is_empty();
            let show_all = pick.show_all;
            let card = popup("font-popup", cx)
                .test_support()
                .bg(p.panel_raised.hsla())
                .w(px(300.))
                .p(px(6.))
                .gap(px(4.))
                .text_size(m.text_sm)
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.font_pick = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(8.))
                        .bg(p.ground.hsla())
                        .child(pick.query.clone()),
                )
                .child(
                    div()
                        .id("font-show-all")
                        .test_support()
                        .px(px(10.))
                        .py(px(3.))
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .cursor_pointer()
                        .tooltip(|_, cx| {
                            tooltip("Monospaced families are listed first; show every installed family.", cx)
                        })
                        .child(if show_all { "Monospace only" } else { "Show all fonts" })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(pick) = &mut this.font_pick {
                                pick.show_all = !pick.show_all;
                            }
                            cx.notify();
                        })),
                )
                .children(rows)
                .when(empty, |d| {
                    d.child(
                        div()
                            .px(px(10.))
                            .text_color(p.text_subtle.hsla())
                            .child(if loading {
                                "Loading fonts…"
                            } else {
                                "No installed font matches"
                            }),
                    )
                });
            slot = slot.child(
                deferred(div().absolute().right_0().top(px(34.)).child(card)).with_priority(3),
            );
        }
        slot.into_any_element()
    }

    /// The theme row's control: the chosen theme's name, opening the
    /// Themes page, where themes are picked and made (#811).
    fn render_theme_link(&mut self, current: &Value, cx: &mut Context<Self>) -> AnyElement {
        let id = current.as_str().unwrap_or(crate::themes::SYSTEM);
        let name = crate::themes::lookup(id, cx)
            .map(|t| t.name.to_string())
            .unwrap_or_else(|| "System".to_owned());
        let t = cx.tokens();
        raised(
            div()
                .px(px(12.))
                .py(px(5.))
                .rounded(px(10.))
                .text_size(t.metrics.text_sm)
                .cursor_pointer()
                .flex()
                .gap(px(8.))
                .child(name)
                .child(div().text_color(t.palette.text_subtle.hsla()).child("›")),
            cx,
        )
        .text_color(t.palette.text.hsla())
        .id(SharedString::from(format!("setting-{}", super::THEME)))
        .test_support()
        .on_click(cx.listener(|this, _, _, cx| this.select(crate::themes::page::PAGE, cx)))
        .into_any_element()
    }

    /// Open the dropdown for `key`, its search field focused.
    fn open_fonts(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let query = cx.new(|cx| PromptInput::new("Search fonts", 1, 1, window, cx));
        let typing = cx.subscribe(&query, |_, _, event: &PromptInputEvent, cx| {
            if matches!(event, PromptInputEvent::Changed) {
                cx.notify();
            }
        });
        let handle = query.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.font_pick = Some(FontPick {
            key: key.to_owned(),
            query,
            show_all: false,
            _typing: typing,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_field(
        &mut self,
        field: &FieldInfo,
        snapshot: &GetResult,
        file: Option<&FileSettings>,
        workspace: Option<&WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let own = file.and_then(|f| f.values.get(&field.key)).cloned();
        let current = own.clone().unwrap_or_else(|| {
            snapshot
                .effective(&field.key, None)
                .unwrap_or_else(|| field.default.clone())
        });
        let problem = file
            .and_then(|f| {
                f.problems
                    .iter()
                    .find(|p| p.key.as_deref() == Some(&field.key))
            })
            .map(|p| p.message.clone())
            .or_else(|| self.input_errors.get(&field.key).cloned());
        let key = field.key.clone();
        let wide = field.kind == FieldKind::Text;
        // A multi-line setting is folded to a button; it opens in place.
        let open_text = wide
            && (self.open_text.contains(&field.key) || self.input_errors.contains_key(&field.key));
        let mut control: Option<AnyElement> = None;
        let mut control_slot: Option<AnyElement> = Some(match field.kind {
            FieldKind::Boolean => {
                let on = current.as_bool().unwrap_or(false);
                switch(format!("setting-{key}").into(), on, cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.write(&key, Some(Value::Bool(!on)), cx)
                    }))
                    .test_support()
                    .into_any_element()
            }
            FieldKind::Enum => {
                let chosen = current.as_str().unwrap_or_default().to_owned();
                let options: Vec<_> = field
                    .values
                    .iter()
                    .map(|v| {
                        let value = v.clone();
                        let key = key.clone();
                        segment(
                            format!("setting-{}-{v}", field.key).into(),
                            choice_label(v),
                            *v == chosen,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.write(&key, Some(Value::String(value.clone())), cx)
                        }))
                        .test_support()
                    })
                    .collect();
                segmented(cx).children(options).into_any_element()
            }
            _ if field.key == super::THEME => self.render_theme_link(&current, cx),
            _ if fonts::is_family_key(&field.key) => {
                self.render_font_control(&key, &current, window, cx)
            }
            FieldKind::Text => {
                if open_text {
                    let input = self.input(field, &current, window, cx);
                    let t = cx.tokens();
                    control = Some(
                        div()
                            .id(SharedString::from(format!("setting-{key}")))
                            .test_support()
                            .w_full()
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(9.))
                            .bg(t.palette.ground.hsla())
                            .text_size(t.metrics.text_sm)
                            .child(input)
                            .into_any_element(),
                    );
                }
                self.render_edit_button(field, &current, own.is_some(), open_text, cx)
            }
            _ => {
                let input = self.input(field, &current, window, cx);
                let t = cx.tokens();
                div()
                    .id(SharedString::from(format!("setting-{key}")))
                    .test_support()
                    .flex_shrink(1.)
                    .w(px(FIELD_WIDTH))
                    .min_w(px(FIELD_MIN))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(9.))
                    .bg(t.palette.ground.hsla())
                    .text_size(t.metrics.text_sm)
                    .child(input)
                    .into_any_element()
            }
        });
        let t = cx.tokens();
        let p = &t.palette;
        let inherited = workspace.is_some() && own.is_none();
        let reset = own.is_some().then(|| {
            let key = field.key.clone();
            let tip = if workspace.is_some() {
                "Reset: remove it from this file and use your user settings"
            } else {
                "Reset: remove it from this file and use the default"
            };
            div()
                .id(SharedString::from(format!("setting-reset-{key}")))
                .test_support()
                .flex_none()
                .size(px(RESET_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(p.surface_selected.hsla()))
                .tooltip(move |_, cx| tooltip(tip, cx))
                .child(icon(Icon::Undo, px(14.), p.text_subtle.hsla()))
                .on_click(cx.listener(move |this, _, _, cx| this.write(&key, None, cx)))
        });
        let user_only = workspace.is_some() && field.scope == FieldScope::User;
        // A title too long for its column is truncated; its tooltip then
        // says it whole, before the description.
        let clipped = self.clipped.borrow().contains(&field.key);
        let tip = match (clipped, field.description.is_empty()) {
            (true, true) => Some(field.title.clone()),
            (true, false) => Some(format!("{}\n{}", field.title, field.description)),
            (false, false) => Some(field.description.clone()),
            (false, true) => None,
        };
        let measure = self.clip_canvas(&field.key, &field.title);
        let mut title = div()
            .id(SharedString::from(format!("setting-title-{}", field.key)))
            .test_support()
            .relative()
            .truncate()
            .text_color(p.text.hsla())
            .child(measure)
            .child(field.title.clone());
        if let Some(tip) = tip {
            title = title.tooltip(move |_, cx| tooltip(tip.clone(), cx));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .py(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(ROW_GAP))
                    .min_h(px(28.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(TITLE_MIN))
                            .flex()
                            .flex_col()
                            .child(title)
                            .when(inherited && !user_only, |d| {
                                d.child(
                                    div()
                                        .text_size(t.metrics.text_xs)
                                        .text_color(p.text_subtle.hsla())
                                        .child("From your user settings"),
                                )
                            })
                            .when(user_only, |d| {
                                d.child(
                                    div()
                                        .text_size(t.metrics.text_xs)
                                        .text_color(p.text_subtle.hsla())
                                        .child("Only in your user settings"),
                                )
                            }),
                    )
                    .children(reset)
                    .when(!user_only, |d| d.child(control_slot.take().unwrap())),
            )
            .when(!user_only && open_text, |d| {
                d.child(control.take().unwrap())
            })
            .when_some(problem, |d, problem| {
                d.child(
                    div()
                        .text_size(t.metrics.text_sm)
                        .text_color(p.rose.hsla())
                        .child(problem),
                )
            })
            .into_any_element()
    }

    /// A multi-line setting, folded: a mark when its value is not the
    /// default, and the button that opens its field in place.
    fn render_edit_button(
        &mut self,
        field: &FieldInfo,
        current: &Value,
        set_here: bool,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let edited = set_here || *current != field.default;
        let key = field.key.clone();
        let button = raised(
            div()
                .px(px(12.))
                .py(px(3.))
                .rounded(px(9.))
                .text_size(t.metrics.text_sm)
                .cursor_pointer()
                .child(if open { "Done" } else { "Edit" }),
            cx,
        )
        .text_color(p.text.hsla())
        .id(SharedString::from(format!("setting-edit-{key}")))
        .test_support()
        .on_click(cx.listener(move |this, _, _, cx| {
            if !this.open_text.remove(&key) {
                this.open_text.insert(key.clone());
            }
            cx.notify();
        }));
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .when(edited, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!("setting-edited-{}", field.key)))
                        .test_support()
                        .text_size(t.metrics.text_xs)
                        .text_color(p.sage.hsla())
                        .tooltip(|_, cx| tooltip("Not the default text", cx))
                        .child("Edited"),
                )
            })
            .child(button)
            .into_any_element()
    }

    /// Finds the section in view once the sections are laid out (they
    /// record where they are while painting, before this), and renders the
    /// list again when it changed.
    fn spy_canvas(&self, order: Vec<SharedString>) -> impl IntoElement + use<> {
        let (scroll, pending, held, places, spied) = (
            self.scroll.clone(),
            Rc::clone(&self.scroll_pending),
            Rc::clone(&self.held),
            Rc::clone(&self.places),
            Rc::clone(&self.spied),
        );
        canvas(
            move |_, window, _| {
                let offset = scroll.offset().y;
                let asked = pending.borrow().clone();
                let kept = held
                    .borrow()
                    .clone()
                    .filter(|(_, at)| (*at - offset).abs() < px(0.5))
                    .map(|(id, _)| id);
                if kept.is_none() {
                    held.borrow_mut().take();
                }
                let found = asked.or(kept).or_else(|| {
                    let places = places.borrow();
                    let sections: Vec<(SharedString, Place)> = order
                        .iter()
                        .filter_map(|id| places.get(id).map(|p| (id.clone(), *p)))
                        .collect();
                    spy(&sections, scroll.bounds().size.height / px(1.))
                });
                if *spied.borrow() != found {
                    *spied.borrow_mut() = found;
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// Measures whether a row's title fits its slot, while painting; the
    /// row says it whole in its tooltip when not.
    fn clip_canvas(&self, key: &str, title: &str) -> impl IntoElement + use<> {
        let (clipped, key, text) = (
            Rc::clone(&self.clipped),
            key.to_owned(),
            SharedString::from(title.to_owned()),
        );
        canvas(
            move |bounds: Bounds<Pixels>, window, _| {
                let style = window.text_style();
                let size = style.font_size.to_pixels(window.rem_size());
                let run = style.to_run(text.len());
                let need = window
                    .text_system()
                    .shape_line(text.clone(), size, &[run], None)
                    .width;
                let over = need > bounds.size.width + px(0.5);
                let mut set = clipped.borrow_mut();
                if over != set.contains(&key) {
                    if over {
                        set.insert(key.clone());
                    } else {
                        set.remove(&key);
                    }
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn render_section(
        &mut self,
        section: &SectionInfo,
        snapshot: &GetResult,
        file: Option<&FileSettings>,
        target: Option<&WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows: Vec<AnyElement> = section
            .fields
            .iter()
            .map(|f| self.render_field(f, snapshot, file, target, window, cx))
            .collect();
        // Where macOS keeps notification permission, or why it shows none
        // (#1117).
        let macos = cfg!(target_os = "macos");
        let notifications_note = if section.id == "alerts" {
            crate::alerts::notify::platform_note(
                macos,
                macos && crate::alerts::notify::in_app_bundle(),
            )
        } else {
            None
        };
        // When the list asked for this section, scroll its top to the top of
        // the page as soon as it is laid out and the width is known.
        let (scroll, pending, avail) = (
            self.scroll.clone(),
            Rc::clone(&self.scroll_pending),
            Rc::clone(&self.avail),
        );
        let this_id = SharedString::from(section.id.clone());
        let tries = Rc::clone(&self.seek_tries);
        let (places, held) = (Rc::clone(&self.places), Rc::clone(&self.held));
        let seek = canvas(
            move |bounds: Bounds<Pixels>, window, _| {
                // Where it is in the page's view, for the scroll-spy.
                let view = scroll.bounds();
                places.borrow_mut().insert(
                    this_id.clone(),
                    Place {
                        top: (bounds.top() - view.top()) / px(1.),
                        bottom: (bounds.bottom() - view.top()) / px(1.),
                    },
                );
                if avail.get() <= 0. || pending.borrow().as_ref() != Some(&this_id) {
                    return;
                }
                // The scroll's range is known after a first paint: look again
                // a few times before giving up (a page that doesn't scroll).
                if scroll.max_offset().y <= px(0.) && tries.get() < 5 {
                    tries.set(tries.get() + 1);
                    window.refresh();
                    return;
                }
                tries.set(0);
                pending.borrow_mut().take();
                let view = scroll.bounds();
                let at = scroll.offset();
                let wanted = at.y - (bounds.origin.y - view.origin.y);
                let y = wanted.clamp(-scroll.max_offset().y, px(0.));
                scroll.set_offset(gpui::point(at.x, y));
                // Highlighted until the page scrolls from here, even when
                // it couldn't bring the section to the top.
                *held.borrow_mut() = Some((this_id.clone(), y));
                window.refresh();
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        // The description is the title's tooltip; the notice (a change that
        // applies once the daemon restarts, say) stays on screen.
        let tooltip_text = section
            .description
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(str::to_owned);
        let notice = section
            .notice
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned);
        let t = cx.tokens();
        let p = &t.palette;
        let mut title = div()
            .id(SharedString::from(format!(
                "settings-section-title-{}",
                section.id
            )))
            .test_support()
            .text_size(px(15.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.text.hsla())
            .child(section.title.clone());
        if let Some(text) = tooltip_text {
            title = title.tooltip(move |_, cx| tooltip(text.clone(), cx));
        }
        div()
            .id(SharedString::from(format!(
                "settings-section-{}",
                section.id
            )))
            .test_support()
            .relative()
            .flex()
            .flex_col()
            .child(seek)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_baseline()
                    .gap_x(px(12.))
                    .pb(px(6.))
                    .border_b_1()
                    .border_color(p.border.hsla())
                    .child(title)
                    .when_some(notice, |d, notice| {
                        d.child(
                            div()
                                .id(SharedString::from(format!(
                                    "settings-section-note-{}",
                                    section.id
                                )))
                                .test_support()
                                // On a line of its own in a narrow column, it
                                // wraps inside the column.
                                .max_w_full()
                                .text_size(t.metrics.text_xs)
                                .text_color(p.text_subtle.hsla())
                                .child(notice),
                        )
                    }),
            )
            .when_some(notifications_note, |d, note| {
                d.child(
                    div()
                        .id("settings-notifications-note")
                        .py(px(6.))
                        .text_size(t.metrics.text_sm)
                        .text_color(p.sand.hsla())
                        .child(note),
                )
            })
            .children(rows)
            .into_any_element()
    }
}

/// Which section goes to which of `columns` columns: the next section
/// (in the schema's order) to the shortest column, by its row count.
pub(super) fn column_of(weights: &[usize], columns: usize) -> Vec<usize> {
    let mut heights = vec![0usize; columns.max(1)];
    weights
        .iter()
        .map(|w| {
            let at = (0..heights.len()).min_by_key(|c| heights[*c]).unwrap_or(0);
            heights[at] += w;
            at
        })
        .collect()
}

/// Where a section is, in px from the top of the page's view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    pub top: f32,
    pub bottom: f32,
}

/// The scroll-spy: the section in view among `sections` (in the schema's
/// order, with where each is), for a view `height` px tall. That is the
/// visible section whose header is at or above the view's top and nearest
/// it (the first such in order on a tie), else the first visible one.
pub(super) fn spy(sections: &[(SharedString, Place)], height: f32) -> Option<SharedString> {
    let visible = || {
        sections
            .iter()
            .filter(move |(_, p)| p.bottom > 0.5 && p.top < height)
    };
    let mut best: Option<&(SharedString, Place)> = None;
    for s in visible().filter(|(_, p)| p.top <= 0.5) {
        if best.is_none_or(|b| s.1.top > b.1.top) {
            best = Some(s);
        }
    }
    best.or_else(|| visible().next()).map(|(id, _)| id.clone())
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = get(cx);
        let snapshot = settings.snapshot().cloned();
        let entries = nav_entries(snapshot.as_ref(), cx);
        let selected = self.selected(cx);
        let workspace = self.workspace(cx);
        if workspace.is_none() && self.scope == Scope::Workspace {
            self.scope = Scope::User;
        }
        // A page of its own is highlighted while shown; with the sections,
        // the one in view (the scroll-spy), else the one asked for.
        let highlighted = match selected
            .as_ref()
            .and_then(|id| entries.iter().find(|e| e.id() == id))
        {
            Some(NavEntry::Page { .. }) => selected.clone(),
            _ => self
                .spied
                .borrow()
                .clone()
                .filter(|s| {
                    entries
                        .iter()
                        .any(|e| matches!(e, NavEntry::Section { .. }) && e.id() == s)
                })
                .or_else(|| selected.clone()),
        };
        self.highlighted = highlighted.clone();
        let nav = self.render_nav(&entries, highlighted.as_ref(), cx);
        let file = snapshot.as_ref().and_then(|s| match self.scope {
            Scope::User => Some(s.user.clone()),
            Scope::Workspace => s.workspace(&workspace.as_ref()?.id).cloned(),
        });
        let page = selected
            .as_ref()
            .and_then(|id| entries.iter().find(|e| e.id() == id).cloned());
        let is_section = matches!(page, Some(NavEntry::Section { .. }));
        let all_sections = is_section || page.is_none();

        // The header row: the scope bar, the file's problems and its path.
        let mut header: Vec<AnyElement> = Vec::new();
        if all_sections {
            header.push(self.render_scope(workspace.as_ref(), cx));
        }
        if let Some(error) = settings.error() {
            header.push(problem_banner(
                "settings-error",
                vec![format!("Couldn't save: {error}")],
                None,
                cx,
            ));
        }
        if let Some(file) = &file {
            let known = |key: &str| snapshot.as_ref().is_some_and(|s| s.field(key).is_some());
            let lines: Vec<String> = file
                .problems
                .iter()
                .filter(|p| p.key.as_deref().is_none_or(|k| !known(k)))
                .map(|p| match (p.line, &p.key) {
                    (Some(line), Some(_)) => format!("Line {line}: {}", p.message),
                    _ => p.message.clone(),
                })
                .collect();
            if !lines.is_empty() {
                let broken = file.problems.iter().any(|p| p.key.is_none());
                header.push(problem_banner(
                    "settings-problems",
                    lines,
                    broken.then_some("Coqo keeps using the values from before the error."),
                    cx,
                ));
            }
        }
        if all_sections && let Some(file) = &file {
            let t = cx.tokens();
            header.push(
                div()
                    .id("settings-file-path")
                    .test_support()
                    .text_size(t.metrics.text_xs)
                    .text_color(t.palette.text_subtle.hsla())
                    .font_family(t.metrics.font_mono.clone())
                    .child(file.path.clone())
                    .into_any_element(),
            );
        }
        let header = (!header.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(12.))
                .children(header)
                .into_any_element()
        });

        let mut main: Vec<AnyElement> = Vec::new();
        match (page, &snapshot) {
            (_, Some(snapshot)) if all_sections => {
                let target = match self.scope {
                    Scope::User => None,
                    Scope::Workspace => workspace.as_ref().map(|w| w.id.clone()),
                };
                let file = match &target {
                    None => Some(snapshot.user.clone()),
                    Some(w) => snapshot.workspace(w).cloned(),
                };
                let sections: Vec<SectionInfo> = entries
                    .iter()
                    .filter_map(|e| match e {
                        NavEntry::Section { id, .. } => snapshot
                            .sections
                            .iter()
                            .find(|s| s.id.as_str() == id.as_ref())
                            .cloned(),
                        NavEntry::Page { .. } => None,
                    })
                    .collect();
                let columns = if self.avail.get() >= TWO_COLUMNS_FROM {
                    2
                } else {
                    1
                };
                let weights: Vec<usize> = sections.iter().map(|s| 2 + s.fields.len()).collect();
                let placed = column_of(&weights, columns);
                let mut cols: Vec<Vec<AnyElement>> = (0..columns).map(|_| Vec::new()).collect();
                for (section, at) in sections.iter().zip(placed) {
                    let element = self.render_section(
                        section,
                        snapshot,
                        file.as_ref(),
                        target.as_ref(),
                        window,
                        cx,
                    );
                    cols[at].push(element);
                }
                let spy_canvas = self.spy_canvas(
                    sections
                        .iter()
                        .map(|s| SharedString::from(s.id.clone()))
                        .collect(),
                );
                let p = &cx.tokens().palette;
                main.push(
                    panel(p.panel, cx)
                        .id("settings-sections")
                        .test_support()
                        .relative()
                        .flex_none()
                        .px(px(PANEL_PAD))
                        .py(px(PANEL_PAD))
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(COLUMN_GAP))
                        .children(cols.into_iter().enumerate().map(|(ix, col)| {
                            div()
                                .id(SharedString::from(format!("settings-column-{ix}")))
                                .test_support()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(22.))
                                .children(col)
                        }))
                        // Painted after the sections, which say where they are.
                        .child(spy_canvas)
                        .into_any_element(),
                );
            }
            (Some(NavEntry::Page { id, .. }), _) => {
                if let Some(view) = self.custom_page(&id, window, cx) {
                    main.push(div().size_full().child(view).into_any_element());
                }
            }
            _ => {
                let p = &cx.tokens().palette;
                main.push(
                    div()
                        .p(px(18.))
                        .text_color(p.text_muted.hsla())
                        .child("Waiting for Coqo's daemon…")
                        .into_any_element(),
                );
            }
        }
        let avail = Rc::clone(&self.avail);
        let measure = canvas(
            move |bounds: Bounds<Pixels>, window, _| {
                let w = bounds.size.width / px(1.);
                if (avail.get() - w).abs() > 1. {
                    avail.set(w);
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .left_0()
        .top_0()
        .size_full();
        let p = &cx.tokens().palette;
        div()
            .id("settings-page")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .p(px(10.))
            .bg(p.ground.hsla())
            .text_color(p.text.hsla())
            .text_size(cx.tokens().metrics.text_md)
            .child(
                div()
                    .size_full()
                    .flex()
                    .on_drag_move(
                        cx.listener(|this, e: &DragMoveEvent<DraggedNavEdge>, _, cx| {
                            this.nav_width.drag_from_start(e, NAV_GRIP, cx);
                        }),
                    )
                    .child(nav)
                    .child(
                        edge("settings-nav-handle", Axis::Width, NAV_GRIP, DraggedNavEdge)
                            .test_support(),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w(px(0.))
                            .h_full()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(measure)
                            .children(header)
                            .child(
                                div()
                                    .id("settings-main")
                                    .test_support()
                                    .track_scroll(&self.scroll)
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.))
                                    .children(main),
                            ),
                    ),
            )
    }
}
