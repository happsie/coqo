// SPDX-License-Identifier: Apache-2.0

//! The completion menu and signature help (#504).
//!
//! **Where items come from.** The owner gives the editor a
//! [`LanguageAssist`] while the file's language server runs (the ⚡ bolt):
//! it answers completions, resolves one item's documentation and extra
//! edits, and gives signature help. Word completion (#196) is the other
//! source: the identifiers of this buffer and the other open ones. The menu
//! lists the server's items first, then the words under a "Words" label
//! (a word the server also offers is listed once, as the server's item).
//!
//! **When it opens.** Typing a word character starts a session at the
//! word's start: the server is asked at once, and words are offered from two
//! characters on. Typing any other punctuation asks the server with that
//! character as the trigger (the daemon asks only servers that list it, so
//! `.` opens member completion and `(` asks nobody). Typing on in the same
//! word filters the list the editor already has, synchronously, so the menu
//! never flickers; only a list the server marked incomplete is asked again.
//! A newer request supersedes the older one: the editor drops its task and
//! the daemon cancels the server's request (`$/cancelRequest`). Ctrl+Space
//! ([`CodeEditor::show_completions`]) asks without typing.
//!
//! **Keys while it shows.** Up and Down (Page Up and Page Down) move the
//! selection, Enter and Tab accept, Escape closes. They are caught in the
//! capture phase, before the editor's own bindings. A click accepts a row.
//!
//! **Accepting** replaces the word with the item's text in one undo step,
//! together with its additional edits (an auto-import), which the selected
//! item is resolved for as soon as it is selected. A snippet is inserted as
//! the text its placeholders show; Tab and Shift+Tab then walk its tab stops
//! (framed while the walk lasts), and Escape or leaving them ends the walk.
//!
//! **Signature help** opens above the cursor when `(` or `,` is typed and
//! follows every edit while it shows, with the active parameter in the
//! accent colour. It closes when the server has none, when the cursor moves
//! before the call, or on Escape.
//!
//! Offsets are UTF-8 byte offsets in the editor's text.

use std::{ops::Range, rc::Rc, time::Duration};

use gpui_kit::component::input::{
    Enter, Escape, IndentInline, MoveDown, MovePageDown, MovePageUp, MoveUp, OutdentInline,
    RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
};
use gpui_kit::component::{Rope, RopeExt as _};
use gpui_kit::{
    Anchor, AnyElement, App, Context, Div, Focusable as _, FontWeight, HighlightStyle,
    InteractiveElement as _, IntoElement as _, MouseButton, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledText, Task, Window, anchored, deferred,
    div, point, prelude::FluentBuilder as _, px,
};

use super::{CodeEditor, TextEdit, snippet, words};
use crate::{
    theme::ActiveTokens as _,
    widgets::{Icon, TestSupportExt as _, icon, popover, section_label},
};

/// Rows the menu shows at once.
const MAX_ROWS: usize = 10;
const ROW_HEIGHT: f32 = 24.;
const MENU_MIN_WIDTH: f32 = 240.;
const MENU_MAX_WIDTH: f32 = 440.;
const DOC_WIDTH: f32 = 340.;
const DOC_MAX_HEIGHT: f32 = 260.;
/// The room above the cursor signature help needs to show there.
const SIGNATURE_ROOM: f32 = 140.;
/// How long accepting waits for the selected item's resolve.
const RESOLVE_WAIT: Duration = Duration::from_millis(300);
/// Words offered at most.
const MAX_WORDS: usize = 30;

/// What a completion is (LSP's kinds, folded into what the menu draws).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CompletionKind {
    Function,
    Method,
    Constructor,
    Field,
    Variable,
    Constant,
    Class,
    Struct,
    Interface,
    Enum,
    EnumMember,
    Module,
    TypeParameter,
    Keyword,
    Snippet,
    Text,
    File,
    Other,
}

/// Documentation text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Documentation {
    pub text: String,
    /// Markdown; else plain text.
    pub markdown: bool,
}

/// One item a language server offers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompletionItem {
    /// What the menu shows.
    pub label: String,
    pub kind: Option<CompletionKind>,
    /// A signature or type, shown after the label.
    pub detail: Option<String>,
    pub documentation: Option<Documentation>,
    /// What to insert.
    pub insert: String,
    /// `insert` is an LSP snippet.
    pub snippet: bool,
    /// The range `insert` replaces, in the text the request was made at;
    /// `None`: the word before the cursor.
    pub range: Option<Range<usize>>,
    /// More edits elsewhere (an import), in the same text.
    pub additional_edits: Vec<TextEdit>,
    /// Filter by this (else the label).
    pub filter_text: Option<String>,
    /// Sort by this (else the label).
    pub sort_text: Option<String>,
    pub preselect: bool,
    pub deprecated: bool,
    /// Ask [`LanguageAssist::resolve`] with this for the item's lazily
    /// computed documentation and edits; `None`: nothing to resolve.
    pub handle: Option<String>,
}

/// A server's answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Completions {
    pub items: Vec<CompletionItem>,
    /// Typing more should ask again rather than filter this list.
    pub incomplete: bool,
}

/// The signature of the call being typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignatureInfo {
    pub label: String,
    /// The active parameter's byte span in `label`.
    pub active: Option<Range<usize>>,
    pub documentation: Option<Documentation>,
    /// The active parameter's documentation.
    pub parameter_doc: Option<Documentation>,
    /// Which overload this is (0-based), of how many.
    pub index: usize,
    pub count: usize,
}

/// The language server side of completion, for one file. Offsets are the
/// editor's at the time of the call; the tasks answer `None` when there is
/// nothing (no server running, a failure, a superseded request).
pub trait LanguageAssist {
    /// Completions at `offset`. `trigger` is the character just typed, if
    /// it was not a word character; `None` when typing a word or invoked.
    fn completions(
        &self,
        offset: usize,
        trigger: Option<char>,
        cx: &mut App,
    ) -> Task<Option<Completions>>;

    /// `item` with its documentation and extra edits filled in.
    fn resolve(&self, item: &CompletionItem, cx: &mut App) -> Task<Option<CompletionItem>>;

    /// The signature of the call around `offset`.
    fn signature_help(&self, offset: usize, cx: &mut App) -> Task<Option<SignatureInfo>>;
}

/// A row of the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    /// The server's item at this index.
    Server(usize),
    Word(Rc<str>),
}

/// An open completion session: one word being completed.
struct Menu {
    /// Where the word starts.
    start: usize,
    /// The cursor the rows are for.
    cursor: usize,
    trigger: Option<char>,
    /// The server's last answer, and the cursor it was asked at.
    items: Vec<CompletionItem>,
    asked_at: usize,
    incomplete: bool,
    /// Items resolved so far (by index).
    resolved: Vec<bool>,
    resolving: Option<usize>,
    rows: Vec<Row>,
    selected: usize,
    /// The user moved the selection: it stays on its row while the list
    /// changes. Otherwise the best row is selected.
    moved: bool,
    /// The first row shown.
    top: usize,
}

impl Menu {
    fn new(start: usize, cursor: usize, trigger: Option<char>) -> Self {
        Self {
            start,
            cursor,
            trigger,
            items: Vec::new(),
            asked_at: cursor,
            incomplete: false,
            resolved: Vec::new(),
            resolving: None,
            rows: Vec::new(),
            selected: 0,
            moved: false,
            top: 0,
        }
    }

    fn selected_row(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    fn select(&mut self, ix: usize) {
        if self.rows.is_empty() {
            return;
        }
        self.selected = ix.min(self.rows.len() - 1);
        if self.selected < self.top {
            self.top = self.selected;
        } else if self.selected >= self.top + MAX_ROWS {
            self.top = self.selected + 1 - MAX_ROWS;
        }
    }
}

/// An open signature help.
struct Signature {
    /// Where it was opened (the `(` typed); the cursor before it closes it.
    from: usize,
    info: Option<SignatureInfo>,
}

/// A snippet's tab stops being walked.
struct Snippet {
    stops: Vec<Range<usize>>,
    active: usize,
    frames: RangeDecorationCollection,
}

/// An accept waiting for the selected item's resolve.
struct PendingAccept {
    menu: Menu,
    index: usize,
    revision: u64,
}

/// Completion's state in the editor.
#[derive(Default)]
pub(super) struct Assist {
    source: Option<Rc<dyn LanguageAssist>>,
    menu: Option<Menu>,
    request: Option<Task<()>>,
    resolve: Option<Task<()>>,
    signature: Option<Signature>,
    signature_request: Option<Task<()>>,
    snippet: Option<Snippet>,
    pending: Option<PendingAccept>,
    /// The text revision left by the editor's own insert of a completion:
    /// its edit event is not typing.
    own_revision: Option<u64>,
    /// An accept's resolve and its deadline: whichever ends first inserts
    /// the item.
    _accepting: Vec<Task<()>>,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Where the word that ends at `offset` starts.
fn word_start(text: &Rope, offset: usize) -> usize {
    let line = text.offset_to_point(offset).row;
    let line_start = text.line_start_offset(line);
    let before = text.slice(line_start..offset).to_string();
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map_or(before.len(), |(i, _)| i);
    line_start + start
}

/// How well `query` matches `key`, as a bucket (higher is better) and the
/// fuzzy score: `None` when it doesn't match.
fn server_match(query: &str, key: &str) -> Option<(u8, i32)> {
    if query.is_empty() {
        return Some((0, 0));
    }
    let score = words::fuzzy(query, key)?;
    let bucket = if key.starts_with(query) {
        3
    } else if score >= 900 {
        2
    } else {
        1
    };
    Some((bucket, score))
}

impl CodeEditor {
    /// Ask `assist` for completions and signature help while the file's
    /// language server runs; `None` leaves only word completion.
    pub fn set_assist(&mut self, assist: Option<Rc<dyn LanguageAssist>>, cx: &mut Context<Self>) {
        if assist.is_none() {
            self.close_completions(cx);
            self.close_signature(cx);
        }
        self.assist.source = assist;
    }

    /// Whether a language server answers completions here.
    pub fn has_assist(&self) -> bool {
        self.assist.source.is_some()
    }

    /// Open the completion menu at the cursor without typing (Ctrl+Space).
    pub fn show_completions(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self.single_cursor(cx) else {
            return;
        };
        if self.read_only {
            return;
        }
        let start = word_start(self.state.read(cx).text(), cursor);
        self.assist.menu = Some(Menu::new(start, cursor, None));
        self.ask_completions(cursor, None, cx);
        self.refilter(cx);
    }

    /// The menu's rows as they show: each label and whether it is a word;
    /// empty while it is closed. For tests and screenshots.
    pub fn completion_rows(&self) -> Vec<(String, bool)> {
        let Some(menu) = &self.assist.menu else {
            return Vec::new();
        };
        menu.rows
            .iter()
            .map(|row| match row {
                Row::Server(i) => (menu.items[*i].label.clone(), false),
                Row::Word(w) => (w.to_string(), true),
            })
            .collect()
    }

    /// The selected row's index, while the menu shows.
    pub fn completion_selected(&self) -> Option<usize> {
        self.assist
            .menu
            .as_ref()
            .filter(|m| !m.rows.is_empty())
            .map(|m| m.selected)
    }

    /// The selected server item as the menu has it (resolved or not).
    pub fn selected_completion(&self) -> Option<&CompletionItem> {
        let menu = self.assist.menu.as_ref()?;
        match menu.selected_row()? {
            Row::Server(i) => menu.items.get(*i),
            Row::Word(_) => None,
        }
    }

    /// The signature help showing, if any.
    pub fn signature_help(&self) -> Option<&SignatureInfo> {
        self.assist.signature.as_ref()?.info.as_ref()
    }

    /// The snippet tab stops being walked, the active one first.
    pub fn snippet_stops(&self) -> Option<(usize, Vec<Range<usize>>)> {
        self.assist
            .snippet
            .as_ref()
            .map(|s| (s.active, s.stops.clone()))
    }

    fn single_cursor(&self, cx: &App) -> Option<usize> {
        let selections = self.selections(cx);
        match selections.as_slice() {
            [only] if only.is_empty() => Some(only.start),
            _ => None,
        }
    }

    fn menu_visible(&self) -> bool {
        self.assist
            .menu
            .as_ref()
            .is_some_and(|m| !m.rows.is_empty())
    }

    pub(super) fn close_completions(&mut self, cx: &mut Context<Self>) {
        if self.assist.menu.take().is_some() {
            cx.notify();
        }
        self.assist.request = None;
        self.assist.resolve = None;
    }

    fn close_signature(&mut self, cx: &mut Context<Self>) {
        if self.assist.signature.take().is_some() {
            cx.notify();
        }
        self.assist.signature_request = None;
    }

    fn end_snippet(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = self.assist.snippet.take() {
            s.frames.dispose(cx);
            cx.notify();
        }
    }

    /// The user edited the text (`edits` in application order, each in the
    /// coordinates left by the one before): open, filter or close the menu
    /// and the signature help, and move the snippet's stops.
    pub(super) fn assist_after_edit(&mut self, edits: &[TextEdit], cx: &mut Context<Self>) {
        if self
            .assist
            .own_revision
            .take()
            .is_some_and(|rev| rev == self.state.read(cx).document_revision())
        {
            return;
        }
        self.assist.pending = None;
        self.follow_snippet(edits, cx);
        let cursor = match self.single_cursor(cx) {
            Some(c) if !self.read_only && !self.is_composing(cx) => c,
            _ => {
                self.close_completions(cx);
                self.close_signature(cx);
                return;
            }
        };
        let typed = match edits {
            [(range, text)] if range.is_empty() => Some(text.as_str()),
            _ => None,
        };
        let deleted = matches!(edits, [(range, text)] if text.is_empty() && !range.is_empty());
        // A typed character; an auto-closed pair (`()`) counts as its
        // opening character.
        let ch = typed.and_then(|t| {
            let mut chars = t.chars();
            let first = chars.next()?;
            match chars.next() {
                None => Some(first),
                Some(_) if t.chars().count() == 2 && cursor >= first.len_utf8() => Some(first),
                _ => None,
            }
        });
        match ch {
            Some(c) if is_word(c) => self.type_word(cursor, cx),
            Some(c) => {
                self.close_completions(cx);
                if !c.is_whitespace() && self.assist.source.is_some() {
                    self.assist.menu = Some(Menu::new(cursor, cursor, Some(c)));
                    self.ask_completions(cursor, Some(c), cx);
                }
                if matches!(c, '(' | ',') && self.assist.source.is_some() {
                    if self.assist.signature.is_none() {
                        self.assist.signature = Some(Signature {
                            from: cursor,
                            info: None,
                        });
                    }
                    self.ask_signature(cursor, cx);
                    return;
                }
            }
            None if deleted => match &self.assist.menu {
                Some(m) if cursor > m.start || (cursor == m.start && m.trigger.is_some()) => {
                    self.type_word(cursor, cx)
                }
                _ => self.close_completions(cx),
            },
            None => self.close_completions(cx),
        }
        match &self.assist.signature {
            Some(s) if cursor < s.from => self.close_signature(cx),
            Some(_) => self.ask_signature(cursor, cx),
            None => {}
        }
    }

    /// Whether the edit being reported is the editor's own insert of a
    /// completion.
    pub(super) fn is_own_step(&self, cx: &App) -> bool {
        self.assist.own_revision == Some(self.state.read(cx).document_revision())
    }

    /// Someone else edited the text: the menu's offsets no longer hold, so it
    /// closes; the signature help stays on its call.
    pub(super) fn assist_after_remote_edit(&mut self, edits: &[TextEdit], cx: &mut Context<Self>) {
        self.assist.pending = None;
        self.close_completions(cx);
        self.end_snippet(cx);
        if let Some(s) = self.assist.signature.as_mut() {
            s.from = super::map_offset(s.from, edits);
        }
    }

    /// A word character was typed (or deleted) at `cursor`.
    fn type_word(&mut self, cursor: usize, cx: &mut Context<Self>) {
        let start = word_start(self.state.read(cx).text(), cursor);
        let same = self.assist.menu.as_ref().is_some_and(|m| m.start == start);
        if same {
            let menu = self.assist.menu.as_mut().expect("checked");
            menu.cursor = cursor;
            if menu.incomplete {
                let trigger = menu.trigger;
                self.ask_completions(cursor, trigger.filter(|_| cursor == start), cx);
            }
        } else {
            self.assist.menu = Some(Menu::new(start, cursor, None));
            self.ask_completions(cursor, None, cx);
        }
        self.refilter(cx);
    }

    /// Ask the server for the open menu's word. The older request, if any,
    /// is dropped (and cancelled in the daemon).
    fn ask_completions(&mut self, cursor: usize, trigger: Option<char>, cx: &mut Context<Self>) {
        let Some(source) = self.assist.source.clone() else {
            return;
        };
        let Some(start) = self.assist.menu.as_ref().map(|m| m.start) else {
            return;
        };
        let answer = source.completions(cursor, trigger, cx);
        self.assist.request = Some(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| this.answered(start, cursor, answer, cx));
        }));
    }

    fn answered(
        &mut self,
        start: usize,
        asked_at: usize,
        answer: Option<Completions>,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.assist.menu.as_mut().filter(|m| m.start == start) else {
            return;
        };
        let Some(answer) = answer else {
            return;
        };
        menu.resolved = vec![false; answer.items.len()];
        menu.resolving = None;
        menu.items = answer.items;
        menu.incomplete = answer.incomplete;
        menu.asked_at = asked_at;
        self.assist.resolve = None;
        self.refilter(cx);
    }

    /// Rebuild the rows for the text typed so far, keeping the selected row
    /// where it is still there.
    fn refilter(&mut self, cx: &mut Context<Self>) {
        let words_on = self.words_enabled();
        let Some(menu) = self.assist.menu.as_ref() else {
            return;
        };
        let (start, cursor) = (menu.start, menu.cursor);
        let prefix = {
            let text = self.state.read(cx).text();
            text.slice(start..cursor.min(text.len())).to_string()
        };
        let mut matched: Vec<(u8, i32, usize)> = menu
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let key = item.filter_text.as_deref().unwrap_or(&item.label);
                server_match(&prefix, key).map(|(bucket, score)| (bucket, score, i))
            })
            .collect();
        matched.sort_by(|a, b| {
            let (ia, ib) = (&menu.items[a.2], &menu.items[b.2]);
            b.0.cmp(&a.0)
                .then_with(|| {
                    let sa = ia.sort_text.as_deref().unwrap_or(&ia.label);
                    let sb = ib.sort_text.as_deref().unwrap_or(&ib.label);
                    sa.cmp(sb)
                })
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| ia.label.cmp(&ib.label))
        });
        let mut rows: Vec<Row> = matched.iter().map(|m| Row::Server(m.2)).collect();
        if words_on && prefix.chars().count() >= words::MIN_PREFIX {
            let offered: std::collections::HashSet<&str> = matched
                .iter()
                .map(|m| menu.items[m.2].label.as_str())
                .collect();
            let words = self.words_for(&prefix, cx);
            rows.extend(
                words
                    .into_iter()
                    .filter(|w| !offered.contains(w.as_str()))
                    .take(MAX_WORDS)
                    .map(|w| Row::Word(w.into())),
            );
        }
        let menu = self.assist.menu.as_mut().expect("checked");
        let before = menu.selected_row().cloned();
        let preselect = rows
            .iter()
            .position(|r| matches!(r, Row::Server(i) if menu.items[*i].preselect));
        let selected = before
            .filter(|_| menu.moved)
            .and_then(|b| rows.iter().position(|r| *r == b))
            .or(preselect)
            .unwrap_or(0);
        let changed = menu.rows != rows;
        menu.rows = rows;
        if changed {
            menu.top = 0;
        }
        menu.select(selected);
        self.resolve_selected(cx);
        cx.notify();
    }

    fn move_selection(&mut self, by: isize, wrap: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.assist.menu.as_mut() else {
            return;
        };
        let len = menu.rows.len() as isize;
        if len == 0 {
            return;
        }
        let next = menu.selected as isize + by;
        let next = if wrap {
            next.rem_euclid(len)
        } else {
            next.clamp(0, len - 1)
        };
        menu.select(next as usize);
        menu.moved = true;
        self.resolve_selected(cx);
        cx.notify();
    }

    /// Resolve the selected item's documentation and edits, once.
    fn resolve_selected(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.assist.source.clone() else {
            return;
        };
        let Some(menu) = self.assist.menu.as_mut() else {
            return;
        };
        let Some(Row::Server(i)) = menu.selected_row().cloned() else {
            return;
        };
        if menu.resolved.get(i).copied().unwrap_or(true)
            || menu.resolving == Some(i)
            || menu.items[i].handle.is_none()
        {
            return;
        }
        menu.resolving = Some(i);
        let start = menu.start;
        let label = menu.items[i].label.clone();
        let task = source.resolve(&menu.items[i], cx);
        self.assist.resolve = Some(cx.spawn(async move |this, cx| {
            let item = task.await;
            let _ = this.update(cx, |this, cx| this.resolved(start, i, &label, item, cx));
        }));
    }

    fn resolved(
        &mut self,
        start: usize,
        index: usize,
        label: &str,
        item: Option<CompletionItem>,
        cx: &mut Context<Self>,
    ) {
        let mine =
            |m: &Menu| m.start == start && m.items.get(index).is_some_and(|i| i.label == label);
        if let Some(menu) = self.assist.menu.as_mut().filter(|m| mine(m)) {
            if menu.resolving == Some(index) {
                menu.resolving = None;
            }
            menu.resolved[index] = true;
            if let Some(item) = item {
                menu.items[index] = item;
            }
            cx.notify();
        }
    }

    /// Accept the selected row.
    fn accept_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.assist.menu.as_ref().map(|m| m.selected) {
            self.accept(ix, window, cx);
        }
    }

    /// Accept row `ix`: insert it (waiting briefly for its resolve, so its
    /// auto-import comes in the same step).
    fn accept(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut menu) = self.assist.menu.take() else {
            return;
        };
        self.assist.request = None;
        menu.select(ix);
        let Some(row) = menu.selected_row().cloned() else {
            return;
        };
        cx.notify();
        let index = match row {
            Row::Word(word) => {
                let cursor = menu.cursor;
                self.insert_completion(
                    &menu,
                    (menu.start..cursor, word.to_string()),
                    &[],
                    false,
                    window,
                    cx,
                );
                return;
            }
            Row::Server(i) => i,
        };
        let waiting = menu.items[index].handle.is_some()
            && !menu.resolved.get(index).copied().unwrap_or(true)
            && self.assist.source.is_some();
        if !waiting {
            self.apply_item(&menu, index, window, cx);
            return;
        }
        // Ask again (the selection's resolve goes with the menu), and insert
        // with the answer, or without it after a short wait.
        self.assist.resolve = None;
        let Some(source) = self.assist.source.clone() else {
            return;
        };
        let resolve = source.resolve(&menu.items[index], cx);
        let revision = self.state.read(cx).document_revision();
        self.assist.pending = Some(PendingAccept {
            menu,
            index,
            revision,
        });
        let answered = cx.spawn_in(window, async move |this, cx| {
            let item = resolve.await;
            let _ = this.update_in(cx, |this, window, cx| this.finish_accept(item, window, cx));
        });
        let deadline = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(RESOLVE_WAIT).await;
            let _ = this.update_in(cx, |this, window, cx| this.finish_accept(None, window, cx));
        });
        self.assist._accepting = vec![answered, deadline];
    }

    /// Insert the accept that waited for its resolve (`item`: the resolved
    /// item, if it came), unless the text changed meanwhile.
    fn finish_accept(
        &mut self,
        item: Option<CompletionItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut pending) = self.assist.pending.take() else {
            return;
        };
        self.assist._accepting.clear();
        if self.state.read(cx).document_revision() != pending.revision {
            return;
        }
        if let Some(item) = item {
            pending.menu.items[pending.index] = item;
        }
        self.apply_item(&pending.menu, pending.index, window, cx);
    }

    /// Insert the server's item `index` of `menu`.
    fn apply_item(
        &mut self,
        menu: &Menu,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = &menu.items[index];
        let cursor = menu.cursor;
        // Offsets at or after where the request was made moved with the
        // typing since.
        let delta = cursor as isize - menu.asked_at as isize;
        let shift = |offset: usize| -> usize {
            if offset >= menu.asked_at {
                (offset as isize + delta).max(0) as usize
            } else {
                offset
            }
        };
        let range = item
            .range
            .as_ref()
            .map(|r| r.start.min(cursor)..shift(r.end).max(cursor))
            .unwrap_or(menu.start..cursor);
        let extra: Vec<TextEdit> = item
            .additional_edits
            .iter()
            .map(|(r, t)| (shift(r.start)..shift(r.end), t.clone()))
            .filter(|(r, _)| r.end <= range.start || r.start >= range.end)
            .collect();
        self.insert_completion(
            menu,
            (range, item.insert.clone()),
            &extra,
            item.snippet,
            window,
            cx,
        );
    }

    /// Replace `main` and apply `extra` in one step, then put the cursor
    /// after the inserted text, or on a snippet's first tab stop.
    fn insert_completion(
        &mut self,
        _menu: &Menu,
        main: TextEdit,
        extra: &[TextEdit],
        is_snippet: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (range, insert) = main;
        let expanded = if is_snippet {
            snippet::expand(&insert)
        } else {
            snippet::Expanded {
                text: insert,
                stops: Vec::new(),
            }
        };
        let mut edits: Vec<TextEdit> = extra.to_vec();
        edits.push((range.clone(), expanded.text.clone()));
        // Where the inserted text lands: edits before it move it.
        let before: isize = extra
            .iter()
            .filter(|(r, _)| r.end <= range.start)
            .map(|(r, t)| t.len() as isize - r.len() as isize)
            .sum();
        let at = (range.start as isize + before) as usize;
        self.end_snippet(cx);
        self.state
            .update(cx, |state, cx| state.apply_local_edits(&edits, window, cx));
        self.assist.own_revision = Some(self.state.read(cx).document_revision());
        let stops: Vec<Range<usize>> = expanded
            .stops
            .iter()
            .map(|s| at + s.start..at + s.end)
            .collect();
        let cursor = stops
            .first()
            .cloned()
            .unwrap_or(at + expanded.text.len()..at + expanded.text.len());
        self.set_selections(std::slice::from_ref(&cursor), cx);
        // A snippet with more than its final position is walked with Tab.
        if stops.len() > 1
            || stops
                .first()
                .is_some_and(|s| s.end < at + expanded.text.len())
        {
            let frames = self.snippet_frames(&stops, cx);
            self.assist.snippet = Some(Snippet {
                stops,
                active: 0,
                frames,
            });
        }
        cx.notify();
    }

    fn snippet_frames(
        &mut self,
        stops: &[Range<usize>],
        cx: &mut Context<Self>,
    ) -> RangeDecorationCollection {
        let color = cx.tokens().palette.blue.alpha(0.6);
        let frames: Vec<RangeDecoration> = stops
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| {
                RangeDecoration::new(s.clone())
                    .with_style(RangeDecorationStyle::Frame)
                    .with_color(color)
            })
            .collect();
        self.state.update(cx, |state, cx| {
            state.create_range_decorations_collection(frames, cx)
        })
    }

    /// Move the snippet's stops through the user's edits; leaving the
    /// active stop ends the walk.
    fn follow_snippet(&mut self, edits: &[TextEdit], cx: &mut Context<Self>) {
        let Some(snippet) = self.assist.snippet.as_mut() else {
            return;
        };
        for edit in edits {
            for (i, stop) in snippet.stops.iter_mut().enumerate() {
                *stop = snippet::map_range(stop, edit, i == snippet.active);
            }
        }
        let active = snippet.stops[snippet.active].clone();
        let inside = self
            .single_cursor(cx)
            .is_some_and(|c| active.start <= c && c <= active.end);
        if !inside {
            self.end_snippet(cx);
        }
    }

    /// Tab (`forward`) or Shift+Tab in a snippet: the next or previous
    /// stop. Past the last one the walk ends.
    fn snippet_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(snippet) = self.assist.snippet.as_mut() else {
            return;
        };
        let next = if forward {
            snippet.active + 1
        } else {
            snippet.active.saturating_sub(1)
        };
        if next >= snippet.stops.len() {
            self.end_snippet(cx);
            return;
        }
        snippet.active = next;
        let range = snippet.stops[next].clone();
        let last = next + 1 == snippet.stops.len();
        self.set_selections(std::slice::from_ref(&range), cx);
        if last {
            self.end_snippet(cx);
        }
        cx.notify();
    }

    fn ask_signature(&mut self, cursor: usize, cx: &mut Context<Self>) {
        let Some(source) = self.assist.source.clone() else {
            return;
        };
        let answer = source.signature_help(cursor, cx);
        self.assist.signature_request = Some(cx.spawn(async move |this, cx| {
            let info = answer.await;
            let _ = this.update(cx, |this, cx| {
                match info {
                    Some(info) => {
                        if let Some(s) = this.assist.signature.as_mut() {
                            s.info = Some(info);
                        }
                    }
                    None => this.assist.signature = None,
                }
                cx.notify();
            });
        }));
    }

    /// Escape: close the menu, else the signature help, else end the
    /// snippet walk. `false` when none was open (the key goes on).
    fn assist_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.assist.menu.is_some() {
            let visible = self.menu_visible();
            self.close_completions(cx);
            if visible {
                return true;
            }
        }
        if self
            .assist
            .signature
            .as_ref()
            .is_some_and(|s| s.info.is_some())
        {
            self.close_signature(cx);
            return true;
        }
        if self.assist.snippet.is_some() {
            self.end_snippet(cx);
            return true;
        }
        false
    }

    /// Before drawing: close what no longer fits the editor (it lost the
    /// keyboard, or the cursor moved away).
    fn check_assist(&mut self, window: &Window, cx: &mut Context<Self>) {
        let focused = self.state.read(cx).focus_handle(cx).is_focused(window);
        let cursor = self.single_cursor(cx);
        if let Some(menu) = &self.assist.menu
            && (!focused || cursor != Some(menu.cursor))
        {
            self.close_completions(cx);
        }
        if let Some(s) = &self.assist.signature
            && (!focused || cursor.is_none_or(|c| c < s.from))
        {
            self.close_signature(cx);
        }
    }

    /// The capture-phase key handlers for the menu, the signature help and
    /// the snippet walk.
    pub(super) fn assist_keys(&self, el: Div, cx: &mut Context<Self>) -> Div {
        el.capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
            if this.menu_visible() {
                cx.stop_propagation();
                this.move_selection(1, true, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
            if this.menu_visible() {
                cx.stop_propagation();
                this.move_selection(-1, true, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &MovePageDown, _, cx| {
            if this.menu_visible() {
                cx.stop_propagation();
                this.move_selection(MAX_ROWS as isize, false, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &MovePageUp, _, cx| {
            if this.menu_visible() {
                cx.stop_propagation();
                this.move_selection(-(MAX_ROWS as isize), false, cx);
            }
        }))
        .capture_action(cx.listener(|this, action: &Enter, window, cx| {
            if this.menu_visible() && Enter::is_primary(action) {
                cx.stop_propagation();
                this.accept_selected(window, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
            if this.menu_visible() {
                cx.stop_propagation();
                this.accept_selected(window, cx);
            } else if this.assist.snippet.is_some() {
                cx.stop_propagation();
                this.snippet_step(true, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &OutdentInline, _, cx| {
            if !this.menu_visible() && this.assist.snippet.is_some() {
                cx.stop_propagation();
                this.snippet_step(false, cx);
            }
        }))
        .capture_action(cx.listener(|this, _: &Escape, _, cx| {
            if this.assist_escape(cx) {
                cx.stop_propagation();
            }
        }))
    }

    /// The menu and the signature help, drawn over the window.
    pub(super) fn render_assist(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.check_assist(window, cx);
        let mut out = Vec::new();
        if let Some(el) = self.render_signature(cx) {
            out.push(el);
        }
        if let Some(el) = self.render_menu(cx) {
            out.push(el);
        }
        out
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.assist.menu.as_ref().filter(|m| !m.rows.is_empty())?;
        let bounds = self
            .state
            .read(cx)
            .range_to_bounds(&(menu.start..menu.start))?;
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let prefix: String = {
            let text = self.state.read(cx).text();
            text.slice(menu.start..menu.cursor.min(text.len()))
                .to_string()
        };
        let mut list = div().flex().flex_col().p(px(4.));
        let shown = menu.top..(menu.top + MAX_ROWS).min(menu.rows.len());
        let first_word = menu.rows.iter().position(|r| matches!(r, Row::Word(_)));
        for ix in shown {
            if Some(ix) == first_word {
                list = list.child(
                    section_label("Words", cx)
                        .id("completion-words")
                        .test_support()
                        .when(ix > 0, |d| {
                            d.mt(px(2.)).border_t_1().border_color(p.border.hsla())
                        }),
                );
            }
            let (label, kind, detail, deprecated) = match &menu.rows[ix] {
                Row::Server(i) => {
                    let item = &menu.items[*i];
                    (
                        item.label.clone(),
                        item.kind,
                        item.detail.clone(),
                        item.deprecated,
                    )
                }
                Row::Word(w) => (w.to_string(), None, None, false),
            };
            let selected = ix == menu.selected;
            let (glyph, color) = kind_glyph(kind, cx);
            let highlights = match_ranges(&prefix, &label)
                .into_iter()
                .map(|r| {
                    (
                        r,
                        HighlightStyle {
                            color: Some(p.blue.hsla()),
                            font_weight: Some(FontWeight::SEMIBOLD),
                            ..Default::default()
                        },
                    )
                })
                .collect::<Vec<_>>();
            list = list.child(
                div()
                    .id(("completion-row", ix))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(ROW_HEIGHT))
                    .px(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.surface_selected.hsla()))
                    .when(!selected, |d| d.hover(|d| d.bg(p.surface_strong.hsla())))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.accept(ix, window, cx);
                        }),
                    )
                    .child(icon(glyph, px(13.), color).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(m.font_mono.clone())
                            .text_size(m.text_sm)
                            .text_color(if selected {
                                p.text.hsla()
                            } else {
                                p.text_muted.hsla()
                            })
                            .when(deprecated, |d| d.line_through())
                            .child(
                                StyledText::new(SharedString::from(label))
                                    .with_highlights(highlights),
                            ),
                    )
                    .children(detail.map(|d| {
                        div()
                            .flex_none()
                            .max_w(px(180.))
                            .truncate()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(SharedString::from(d))
                    })),
            );
        }
        let doc = self.render_doc(menu, cx);
        let card = div()
            .flex()
            .items_start()
            .gap(px(6.))
            .child(
                popover(cx)
                    .id("completion-menu")
                    .test_support()
                    .occlude()
                    .min_w(px(MENU_MIN_WIDTH))
                    .max_w(px(MENU_MAX_WIDTH))
                    .child(list),
            )
            .children(doc);
        let at = point(bounds.left() - px(34.), bounds.bottom() + px(4.));
        Some(
            deferred(anchored().anchor(Anchor::TopLeft).position(at).child(card))
                .with_priority(2)
                .into_any_element(),
        )
    }

    fn render_doc(&self, menu: &Menu, cx: &App) -> Option<AnyElement> {
        let Some(Row::Server(i)) = menu.selected_row() else {
            return None;
        };
        let item = &menu.items[*i];
        if item.documentation.is_none() && item.detail.is_none() {
            return None;
        }
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        Some(
            popover(cx)
                .id("completion-doc")
                .test_support()
                .occlude()
                .w(px(DOC_WIDTH))
                .max_h(px(DOC_MAX_HEIGHT))
                .overflow_y_scroll()
                .p(px(10.))
                .gap(px(6.))
                .children(item.detail.clone().map(|d| {
                    div()
                        .font_family(m.font_mono.clone())
                        .text_size(m.text_sm)
                        .text_color(p.text_muted.hsla())
                        .child(SharedString::from(d))
                }))
                .children(
                    item.documentation
                        .as_ref()
                        .map(|doc| documentation(("completion-doc-text", *i), doc, cx)),
                )
                .into_any_element(),
        )
    }

    fn render_signature(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.assist.signature.as_ref()?;
        let info = s.info.as_ref()?;
        let cursor = self.single_cursor(cx)?;
        let bounds = self.state.read(cx).range_to_bounds(&(cursor..cursor))?;
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let highlights = info
            .active
            .clone()
            .filter(|r| {
                r.end <= info.label.len()
                    && info.label.is_char_boundary(r.start)
                    && info.label.is_char_boundary(r.end)
            })
            .map(|r| {
                vec![(
                    r,
                    HighlightStyle {
                        color: Some(p.blue.hsla()),
                        font_weight: Some(FontWeight::SEMIBOLD),
                        underline: Some(gpui_kit::UnderlineStyle {
                            thickness: px(1.),
                            color: Some(p.blue.hsla()),
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                )]
            })
            .unwrap_or_default();
        let card = popover(cx)
            .id("signature-help")
            .test_support()
            .occlude()
            .max_w(px(560.))
            .px(px(12.))
            .py(px(8.))
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(m.font_mono.clone())
                            .text_size(m.text_sm)
                            .text_color(p.text.hsla())
                            .child(
                                StyledText::new(SharedString::from(info.label.clone()))
                                    .with_highlights(highlights),
                            ),
                    )
                    .when(info.count > 1, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(m.text_xs)
                                .text_color(p.text_subtle.hsla())
                                .child(SharedString::from(format!(
                                    "{}/{}",
                                    info.index + 1,
                                    info.count
                                ))),
                        )
                    }),
            )
            .children(
                info.parameter_doc
                    .as_ref()
                    .map(|d| documentation("signature-param-doc", d, cx)),
            )
            .children(info.documentation.as_ref().map(|d| {
                div()
                    .text_color(p.text_muted.hsla())
                    .child(documentation("signature-doc", d, cx))
            }));
        // Above the line, or under it when the window has no room above
        // (it must never cover the line being typed).
        let (anchor, at) = if bounds.top() > px(SIGNATURE_ROOM) {
            (
                Anchor::BottomLeft,
                point(bounds.left() - px(12.), bounds.top() - px(4.)),
            )
        } else {
            (
                Anchor::TopLeft,
                point(bounds.left() - px(12.), bounds.bottom() + px(4.)),
            )
        };
        Some(
            deferred(anchored().anchor(anchor).position(at).child(card))
                .with_priority(2)
                .into_any_element(),
        )
    }
}

/// Documentation as text: Markdown rendered, plain text wrapped.
fn documentation(id: impl Into<gpui_kit::ElementId>, doc: &Documentation, cx: &App) -> AnyElement {
    let t = cx.tokens();
    if doc.markdown {
        div()
            .text_size(t.metrics.text_sm)
            .child(crate::text::markdown(id, doc.text.clone()))
            .into_any_element()
    } else {
        div()
            .text_size(t.metrics.text_sm)
            .text_color(t.palette.text_muted.hsla())
            .child(SharedString::from(doc.text.clone()))
            .into_any_element()
    }
}

/// The icon and colour of a row: by kind for the server's items, plain text
/// for words.
fn kind_glyph(kind: Option<CompletionKind>, cx: &App) -> (Icon, gpui_kit::Hsla) {
    use CompletionKind as K;
    let p = &cx.tokens().palette;
    match kind {
        Some(K::Function | K::Method | K::Constructor) => (Icon::SquareFunction, p.blue.hsla()),
        Some(K::Class | K::Struct | K::Enum) => (Icon::Box, p.peach.hsla()),
        Some(K::Interface | K::TypeParameter) => (Icon::Type, p.lavender.hsla()),
        Some(K::Field | K::Variable | K::Constant | K::EnumMember) => {
            (Icon::Variable, p.sage.hsla())
        }
        Some(K::Module) => (Icon::Braces, p.text_muted.hsla()),
        Some(K::Keyword | K::Snippet) => (Icon::Braces, p.sand.hsla()),
        Some(K::File) => (Icon::File, p.text_muted.hsla()),
        Some(K::Text | K::Other) | None => (Icon::FileText, p.text_subtle.hsla()),
    }
}

/// The bytes of `label` the typed `query` matched, to paint: the prefix, or
/// each character in order.
fn match_ranges(query: &str, label: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut chars = label.char_indices().peekable();
    for q in query.chars().flat_map(char::to_lowercase) {
        let Some((i, c)) = chars
            .by_ref()
            .find(|(_, c)| c.to_lowercase().eq(std::iter::once(q)))
        else {
            return Vec::new();
        };
        let end = i + c.len_utf8();
        match out.last_mut() {
            Some(last) if last.end == i => last.end = end,
            _ => out.push(i..end),
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod unit {
    use super::*;

    #[test]
    fn matched_characters_merge_into_runs() {
        assert_eq!(match_ranges("fo", "fooBar"), [0..2]);
        assert_eq!(match_ranges("fB", "fooBar"), [0..1, 3..4]);
        assert!(match_ranges("zz", "fooBar").is_empty());
    }

    #[test]
    fn server_items_match_by_prefix_first() {
        assert_eq!(server_match("al", "alpha").map(|m| m.0), Some(3));
        assert_eq!(server_match("Al", "alpha").map(|m| m.0), Some(2));
        assert_eq!(server_match("ph", "alpha").map(|m| m.0), Some(1));
        assert!(server_match("x", "alpha").is_none());
        assert_eq!(server_match("", "alpha"), Some((0, 0)));
    }
}
