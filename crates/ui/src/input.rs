// SPDX-License-Identifier: Apache-2.0

//! Text inputs, wrapped so views never touch gpui-component's input directly.
//!
//! [`PromptInput`] is the multi-line field of a chat composer: it grows with
//! its text, `Enter` submits, `Shift+Enter` inserts a newline, and `Escape`
//! (when the field has nothing of its own to dismiss) asks to cancel.
//!
//! It also carries what a composer needs for completions:
//!
//! - **Mentions:** atomic inline chips ([`Mention`]) that edit as one unit and
//!   keep an id (a resource URI, say) next to their text.
//! - **Captured keys:** while [`PromptInput::set_capture`] is on (a popover is
//!   open), `Up`, `Down`, `Enter`, `Tab` and `Escape` are reported as
//!   [`PromptInputEvent::Key`] instead of editing the text.
//! - **History keys:** `Up` in an empty field, and `Up`/`Down` while the field
//!   still holds a [`recalled`](PromptInput::recall) prompt, are reported as
//!   keys too, so the owner can step through earlier prompts.
//! - **Pasted images:** with [`PromptInput::set_paste_images`], pasting an image (with no text alongside) is
//!   reported as [`PromptInputEvent::PasteImage`]; the field pastes nothing.
//! - **Edge keys:** with [`PromptInput::set_edge_keys`], `Up` on the text's
//!   first line and `Down` on its last are reported, so arrows can leave a
//!   short field (a question card's answer box).
//! - **Links:** with [`PromptInput::set_links`], a pasted `http(s)://` URL
//!   becomes an atomic link in the text, and clicking it opens the URL. Links
//!   are not [mentions](PromptInput::mentions): the text keeps the URL.

use std::ops::Range;

use gpui_kit::component::input::{
    Enter, Escape, IndentInline, InlineToken, Input, InputContent, InputEvent, InputState,
    MoveDown, MoveLeft, MoveRight, MoveUp, Paste, Textarea, TextareaState,
};
use gpui_kit::component::{Sizable as _, Size};
use gpui_kit::{
    App, AppContext as _, Context, Edges, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};

use crate::ActiveTokens as _;

/// The fields' `Enter` action (`secondary` is `Ctrl/Cmd+Enter`), for a view
/// that handles it before a field does, with `capture_action`.
pub use gpui_kit::component::input::Enter as InputEnter;

/// Emitted by a [`PromptInput`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptInputEvent {
    /// `Enter` (or `Ctrl/Cmd+Enter`) was pressed: send the text.
    Submit,
    /// `Escape` was pressed and the field had nothing to dismiss.
    Cancel,
    /// The text changed.
    Changed,
    /// A key the owner asked for (see the module docs). The field did nothing
    /// with it.
    Key(PromptKey),
    /// Paste was pressed while the clipboard holds an image and no text.
    /// The field pasted nothing; the owner reads the clipboard.
    PasteImage,
}

/// A key reported by [`PromptInputEvent::Key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptKey {
    /// `Up`.
    Up,
    /// `Down`.
    Down,
    /// `Enter` (only while capturing).
    Accept,
    /// `Tab` (only while capturing).
    Complete,
    /// `Escape` (only while capturing).
    Dismiss,
    /// `Left` (only while capturing sideways).
    Left,
    /// `Right` (only while capturing sideways).
    Right,
}

/// An atomic chip in the text, such as `@src/main.rs`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Mention {
    /// What it refers to, such as a `file://` URI. Not shown.
    pub id: SharedString,
    /// The text it stands for in [`PromptInput::text`], such as
    /// `@src/main.rs`. Single line.
    pub text: SharedString,
    /// What the chip shows, such as `@main.rs`.
    pub label: SharedString,
}

/// A mention and its byte range in the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionSpan {
    /// UTF-8 byte range of [`Mention::text`] in the text.
    pub range: Range<usize>,
    /// The mention.
    pub mention: Mention,
}

/// A growing multi-line text field for prompts.
pub struct PromptInput {
    state: Entity<TextareaState>,
    /// Popover keys go to the owner.
    capture: bool,
    /// `Left` and `Right` go to the owner too (a menu with submenus).
    capture_sideways: bool,
    /// The text last set by [`Self::recall`], while it is unchanged.
    recalled: Option<SharedString>,
    /// `Up` / `Down` at the first / last line are reported.
    edge_keys: bool,
    /// Pasting an image is reported.
    paste_images: bool,
    /// `Enter` submits; off, it inserts a newline.
    submit_on_enter: bool,
    /// Pasted URLs become clickable links.
    links: bool,
    /// The text size; `None` is the theme's `text_sm`.
    text_size: Option<Pixels>,
    _events: Subscription,
}

impl std::fmt::Debug for PromptInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptInput")
            .field("capture", &self.capture)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<PromptInputEvent> for PromptInput {}

fn token(mention: &Mention) -> InlineToken {
    InlineToken::new(mention.id.clone(), mention.text.clone()).with_label(mention.label.clone())
}

/// The id prefix of a link token, so links never pass for mentions.
const LINK_ID: &str = "link:";

fn link_token(url: &str) -> InlineToken {
    InlineToken::new(format!("{LINK_ID}{url}"), url.to_owned()).with_label(url.to_owned())
}

/// The URL a token links to, if it is a link.
fn link_url(token: &InlineToken) -> Option<&str> {
    token.id().strip_prefix(LINK_ID)
}

/// The byte ranges of the `http://` and `https://` URLs in `text`.
///
/// A URL starts at a word boundary and runs to whitespace or a character
/// that can't sit in one unquoted (`<>"'` and the backtick). Trailing
/// sentence punctuation is left out, and so is a closing `)` or `]` without
/// its opening one, so `(see https://x.dev/a)` links `https://x.dev/a`.
pub fn link_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find("http") {
        let start = from + found;
        from = start + 4;
        let rest = &text[start..];
        let scheme = ["https://", "http://"]
            .into_iter()
            .find(|scheme| rest.starts_with(scheme));
        let at_boundary = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let Some(scheme) = scheme.filter(|_| at_boundary) else {
            continue;
        };
        let len = rest
            .find(|c: char| c.is_whitespace() || "<>\"'`".contains(c))
            .unwrap_or(rest.len());
        let mut url = &rest[..len];
        loop {
            let trimmed = url.trim_end_matches(['.', ',', ';', ':', '!', '?']);
            let trimmed = match trimmed.chars().next_back() {
                Some(close @ (')' | ']')) => {
                    let open = if close == ')' { '(' } else { '[' };
                    let unbalanced = trimmed.matches(close).count() > trimmed.matches(open).count();
                    if unbalanced {
                        &trimmed[..trimmed.len() - 1]
                    } else {
                        trimmed
                    }
                }
                _ => trimmed,
            };
            if trimmed.len() == url.len() {
                break;
            }
            url = trimmed;
        }
        if url.len() > scheme.len() {
            ranges.push(start..start + url.len());
        }
        from = start + len.max(4);
    }
    ranges
}

impl PromptInput {
    /// A field showing `placeholder` while empty, between `min_rows` and
    /// `max_rows` lines tall.
    pub fn new(
        placeholder: impl Into<SharedString>,
        min_rows: usize,
        max_rows: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = placeholder.into();
        let state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(placeholder)
                .auto_grow(min_rows, max_rows)
                .submit_on_enter(true)
        });
        let events = cx.subscribe(&state, |this, state, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { shift: false, .. } if this.submit_on_enter => {
                cx.emit(PromptInputEvent::Submit)
            }
            InputEvent::Change => {
                if this
                    .recalled
                    .as_ref()
                    .is_some_and(|r| *r != state.read(cx).value())
                {
                    this.recalled = None;
                }
                cx.emit(PromptInputEvent::Changed);
            }
            _ => {}
        });
        Self {
            state,
            capture: false,
            capture_sideways: false,
            recalled: None,
            edge_keys: false,
            paste_images: false,
            submit_on_enter: true,
            links: false,
            text_size: None,
            _events: events,
        }
    }

    /// Set the text in `size` instead of the theme's `text_sm` (the chat
    /// composer's 13.5 px).
    pub fn set_text_size(&mut self, size: Pixels) {
        self.text_size = Some(size);
    }

    /// The text. Mentions appear as their [`Mention::text`].
    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).value().to_string()
    }

    /// The cursor's byte offset in the text.
    pub fn cursor(&self, cx: &App) -> usize {
        self.state.read(cx).cursor()
    }

    /// The mentions, in text order. Links are not mentions.
    pub fn mentions(&self, cx: &App) -> Vec<MentionSpan> {
        self.state
            .read(cx)
            .tokens()
            .iter()
            .filter(|span| link_url(span.token()).is_none())
            .map(|span| MentionSpan {
                range: span.range(),
                mention: Mention {
                    id: span.token().id().clone(),
                    text: span.token().text().clone(),
                    label: span.token().label().clone(),
                },
            })
            .collect()
    }

    /// Replace the text (not recorded in the undo history) and put the
    /// cursor at its end.
    pub fn set_text(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_content(text, Vec::new(), window, cx);
    }

    /// Replace the text and its mentions (each span's range must hold its
    /// mention's text; others are dropped) and put the cursor at the end.
    /// With [links](Self::set_links) on, its URLs become links.
    pub fn set_content(
        &mut self,
        text: impl Into<SharedString>,
        mentions: Vec<MentionSpan>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text: SharedString = text.into();
        let mut content = InputContent::new(text.clone());
        for span in mentions {
            let with = content.clone().with_token(span.range, token(&span.mention));
            if let Ok(with) = with {
                content = with;
            }
        }
        if self.links {
            content = with_links(content, 0..text.len());
        }
        self.recalled = None;
        let end = text.len();
        self.state.update(cx, |state, cx| {
            state.set_value(content, window, cx);
            state.set_selected_range(end..end, cx);
        });
        cx.emit(PromptInputEvent::Changed);
    }

    /// Show an earlier prompt. While it stays unchanged, `Up` and `Down` are
    /// reported as [`PromptKey`]s, so the owner can step on.
    pub fn recall(
        &mut self,
        text: impl Into<SharedString>,
        mentions: Vec<MentionSpan>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text: SharedString = text.into();
        self.set_content(text.clone(), mentions, window, cx);
        self.recalled = Some(text);
    }

    /// Whether the field holds a [`recalled`](Self::recall) prompt, unchanged.
    pub fn is_recalled(&self, cx: &App) -> bool {
        self.recalled
            .as_ref()
            .is_some_and(|r| *r == self.state.read(cx).value())
    }

    /// Replace the byte `range` with a mention chip followed by a space, and
    /// put the cursor after it. Returns whether it was inserted.
    pub fn insert_mention(
        &mut self,
        range: Range<usize>,
        mention: Mention,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let inserted = self.state.update(cx, |state, cx| {
            let ok = state
                .replace_range_with_token(range, token(&mention), window, cx)
                .is_ok();
            if ok {
                state.insert(" ", window, cx);
            }
            ok
        });
        cx.emit(PromptInputEvent::Changed);
        inserted
    }

    /// Replace the byte `range` with `text` and put the cursor after it.
    pub fn replace_range(
        &mut self,
        range: Range<usize>,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text: SharedString = text.into();
        self.state.update(cx, |state, cx| {
            state.set_selected_range(range, cx);
            state.replace(text, window, cx);
        });
        cx.emit(PromptInputEvent::Changed);
    }

    /// While on, `Up`, `Down`, `Enter`, `Tab` and `Escape` are reported as
    /// [`PromptInputEvent::Key`] instead of editing (a popover is open).
    pub fn set_capture(&mut self, capture: bool) {
        self.capture = capture;
    }

    /// While on (and capturing), `Left` and `Right` are reported as well,
    /// instead of moving the cursor.
    pub fn set_capture_sideways(&mut self, on: bool) {
        self.capture_sideways = on;
    }

    /// Whether keys are captured.
    pub fn is_capturing(&self) -> bool {
        self.capture
    }

    /// While on, `Up` with the cursor on the text's first line and `Down`
    /// on its last are reported as [`PromptInputEvent::Key`] instead of
    /// moving the cursor, so the owner can move focus out of the field.
    pub fn set_edge_keys(&mut self, on: bool) {
        self.edge_keys = on;
    }

    /// While on, pasting an image (with no text alongside) is reported as
    /// [`PromptInputEvent::PasteImage`].
    pub fn set_paste_images(&mut self, on: bool) {
        self.paste_images = on;
    }

    /// While on, a pasted URL becomes a link that opens when clicked, and so
    /// do the URLs of text set by [`Self::set_content`].
    pub fn set_links(&mut self, on: bool) {
        self.links = on;
    }

    /// Turn the URLs in `range` (a paste that just landed) into links.
    fn link_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let content = with_links(state.content(), range);
            // Fails only if the selection cuts through a new link: the URLs
            // then stay plain text.
            let _ = state.set_tokens(content, cx);
        });
    }

    /// Whether `Enter` submits (the default) or inserts a newline, as in a
    /// text area of a form.
    pub fn set_submit_on_enter(&mut self, submit: bool, cx: &mut Context<Self>) {
        self.submit_on_enter = submit;
        self.state
            .update(cx, |state, cx| state.set_submit_on_enter(submit, cx));
    }

    fn key(&self, key: PromptKey, cx: &App) -> bool {
        if matches!(key, PromptKey::Left | PromptKey::Right) {
            return self.capture && self.capture_sideways;
        }
        if self.capture {
            return true;
        }
        let state = self.state.read(cx);
        let (text, cursor) = (state.value(), state.cursor().min(state.value().len()));
        let edge = |part: Option<&str>| self.edge_keys && part.is_some_and(|p| !p.contains('\n'));
        match key {
            PromptKey::Up => text.is_empty() || self.is_recalled(cx) || edge(text.get(..cursor)),
            PromptKey::Down => self.is_recalled(cx) || edge(text.get(cursor..)),
            _ => false,
        }
    }

    fn capture_key(&mut self, key: PromptKey, cx: &mut Context<Self>) {
        if self.key(key, cx) {
            cx.emit(PromptInputEvent::Key(key));
            cx.stop_propagation();
        }
    }
}

/// `content` with the URLs in `range` as links, where no token is already.
fn with_links(mut content: InputContent, range: Range<usize>) -> InputContent {
    let text = content.text().clone();
    let Some(part) = text.get(range.clone()) else {
        return content;
    };
    for link in link_ranges(part) {
        let link = range.start + link.start..range.start + link.end;
        if let Ok(with) = content
            .clone()
            .with_token(link.clone(), link_token(&text[link]))
        {
            content = with;
        }
    }
    content
}

impl Focusable for PromptInput {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.read(cx).focus_handle(cx)
    }
}

impl Render for PromptInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            // Capture runs before the field's own handlers.
            .capture_action(
                cx.listener(|this, _: &MoveUp, _, cx| this.capture_key(PromptKey::Up, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &MoveDown, _, cx| this.capture_key(PromptKey::Down, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &MoveLeft, _, cx| this.capture_key(PromptKey::Left, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &MoveRight, _, cx| this.capture_key(PromptKey::Right, cx)),
            )
            .capture_action(cx.listener(|this, enter: &Enter, _, cx| {
                if !enter.shift && !enter.secondary {
                    this.capture_key(PromptKey::Accept, cx)
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, _, cx| {
                this.capture_key(PromptKey::Complete, cx)
            }))
            .capture_action(
                cx.listener(|this, _: &Escape, _, cx| this.capture_key(PromptKey::Dismiss, cx)),
            )
            .capture_action(cx.listener(|this, _: &Paste, window, cx| {
                let clipboard = cx.read_from_clipboard();
                let image_only = this.paste_images
                    && clipboard.as_ref().is_some_and(|item| {
                        item.text().is_none()
                            && item
                                .entries()
                                .iter()
                                .any(|e| matches!(e, gpui_kit::ClipboardEntry::Image(_)))
                    });
                if image_only {
                    cx.emit(PromptInputEvent::PasteImage);
                    cx.stop_propagation();
                    return;
                }
                let has_link = clipboard
                    .and_then(|item| item.text())
                    .is_some_and(|text| !link_ranges(&text).is_empty());
                if this.links && has_link {
                    // The field pastes as usual; the URLs it pasted (from
                    // where the selection started to the cursor after) then
                    // become links.
                    let start = this.state.read(cx).selected_range().start;
                    cx.defer_in(window, move |this, _, cx| {
                        let end = this.cursor(cx);
                        if start < end {
                            this.link_range(start..end, cx);
                        }
                    });
                }
            }))
            // The field propagates `Escape` when it has nothing to dismiss.
            .on_action(cx.listener(|_, _: &Escape, _, cx| cx.emit(PromptInputEvent::Cancel)))
            // It propagates a submitting `Enter` too: handle it here, or the
            // unhandled keystroke is typed as a newline after the submit.
            .on_action(cx.listener(|_, _: &Enter, _, _| {}))
            .child(
                Textarea::new(&self.state)
                    .appearance(false)
                    // The thin scale: the framing view pads the field, and
                    // the text is `text_sm` (gpui-component sets a custom
                    // size's text at 0.875 of it).
                    .with_size(Size::Size(
                        self.text_size.unwrap_or(cx.tokens().metrics.text_sm) / 0.875,
                    ))
                    .editor_padding(Edges::default())
                    // Only with links: a click listener makes every token a
                    // button to assistive tech.
                    .when(self.links, |field| {
                        field.on_token_click(|event, _, cx| {
                            if let Some(url) = link_url(event.token()) {
                                cx.open_url(url);
                            }
                        })
                    })
                    .token(|token, _, cx| {
                        let t = cx.tokens();
                        let p = &t.palette;
                        if link_url(token.token()).is_some() {
                            return div()
                                .h(token.line_height())
                                .max_w(token.available_width())
                                .flex()
                                .items_center()
                                .when(token.is_selected(), |d| d.bg(p.blue.alpha(0.3)))
                                .text_color(p.blue.hsla())
                                .underline()
                                .cursor_pointer()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(token.token().label().clone());
                        }
                        div()
                            .flex()
                            .items_center()
                            .h(token.line_height())
                            .max_w(token.available_width())
                            .px(px(6.))
                            .rounded(px(6.))
                            .bg(if token.is_selected() {
                                p.blue.alpha(0.3)
                            } else {
                                p.raised_top.hsla()
                            })
                            .text_color(p.text_muted.hsla())
                            .text_size(t.metrics.text_sm)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(token.token().label().clone())
                    }),
            )
    }
}

/// A one-line field showing its text as dots: a token or a password.
///
/// [`SecretInput::take`] hands the text over and empties the field, so a
/// pasted token lives in the UI only until it is sent.
pub struct SecretInput {
    state: Entity<InputState>,
    _events: Subscription,
}

/// Emitted by a [`SecretInput`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretInputEvent {
    /// `Enter` was pressed.
    Submit,
    /// The text changed.
    Changed,
}

impl EventEmitter<SecretInputEvent> for SecretInput {}

impl std::fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretInput").finish_non_exhaustive()
    }
}

impl SecretInput {
    /// An empty field showing `placeholder`.
    pub fn new(
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = placeholder.into();
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .masked(true)
        });
        let events = cx.subscribe(&state, |_, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => cx.emit(SecretInputEvent::Submit),
            InputEvent::Change => cx.emit(SecretInputEvent::Changed),
            _ => {}
        });
        Self {
            state,
            _events: events,
        }
    }

    /// The text, leaving the field as it is.
    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).value().to_string()
    }

    /// Whether the field is empty.
    pub fn is_empty(&self, cx: &App) -> bool {
        self.state.read(cx).value().is_empty()
    }

    /// The text, emptying the field.
    pub fn take(&mut self, window: &mut Window, cx: &mut Context<Self>) -> String {
        let text = self.state.read(cx).value().to_string();
        self.clear(window, cx);
        text
    }

    /// Empty the field.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.set_value("", window, cx));
    }

    /// Replace the text (tests).
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.state
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }
}

impl Focusable for SecretInput {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.read(cx).focus_handle(cx)
    }
}

impl Render for SecretInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The thin scale: no chrome of its own (the view frames it, as it
        // does a `PromptInput`), 24 px high, `text_sm`.
        let size = Size::Size(cx.tokens().metrics.text_sm / 0.875);
        div().w_full().child(
            Input::new(&self.state)
                .appearance(false)
                .with_size(size)
                .px_0()
                .py_0(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui_kit::{
        AnyWindowHandle, Bounds, Keystroke, Point, TestAppContext, WindowBounds, WindowOptions,
        size,
    };

    use super::*;
    use gpui_kit::test::TestWindowExt as _;

    struct Harness {
        cx: TestAppContext,
        window: AnyWindowHandle,
        input: Entity<PromptInput>,
        events: Rc<RefCell<Vec<PromptInputEvent>>>,
        _subscription: Subscription,
    }

    fn open() -> Harness {
        let cx = TestAppContext::single();
        let (window, input) = cx.update(|cx| {
            crate::init(crate::Appearance::Dark, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(600.), px(300.)),
                })),
                ..Default::default()
            };
            crate::open_window(options, cx, |window, cx| {
                cx.new(|cx| PromptInput::new("Message", 2, 8, window, cx))
            })
            .expect("open window")
        });
        let events: Rc<RefCell<Vec<PromptInputEvent>>> = Rc::default();
        let sink = events.clone();
        let subscription = cx.update(|cx| {
            cx.subscribe(&input, move |_, e: &PromptInputEvent, _| {
                sink.borrow_mut().push(*e)
            })
        });
        let mut h = Harness {
            cx,
            window,
            input,
            events,
            _subscription: subscription,
        };
        let input = h.input.clone();
        h.cx.update_window(h.window, |_, window, cx| {
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        })
        .unwrap();
        h
    }

    impl Harness {
        fn with<R>(
            &mut self,
            f: impl FnOnce(&mut PromptInput, &mut Window, &mut Context<PromptInput>) -> R,
        ) -> R {
            let input = self.input.clone();
            let result = self
                .cx
                .update_window(self.window, |_, window, cx| {
                    input.update(cx, |input, cx| f(input, window, cx))
                })
                .unwrap();
            self.frame();
            result
        }

        fn frame(&mut self) {
            self.cx
                .update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
            self.cx.run_until_parked();
        }

        fn press(&mut self, keys: &'static str) {
            self.frame();
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(keys).unwrap(), cx);
                })
                .unwrap();
            self.frame();
        }

        fn keys(&self) -> Vec<PromptKey> {
            self.events
                .borrow()
                .iter()
                .filter_map(|e| match e {
                    PromptInputEvent::Key(k) => Some(*k),
                    _ => None,
                })
                .collect()
        }

        fn text(&mut self) -> String {
            self.cx.read(|cx| self.input.read(cx).text(cx))
        }
    }

    /// Copy on select leaves text fields out (#1148): selecting in a field and
    /// pasting over it must still paste the earlier clipboard text.
    #[test]
    fn selecting_in_a_text_field_leaves_the_clipboard_alone() {
        let mut h = open();
        h.cx.update(|cx| {
            crate::copy_on_select::set_enabled(true, cx);
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("before".into()));
        });
        h.with(|i, window, cx| i.set_text("hello world", window, cx));
        h.press("shift-left");
        h.press("shift-left");
        let clipboard = h.cx.read(crate::copy_on_select::clipboard_text);
        assert_eq!(clipboard.as_deref(), Some("before"));
    }

    #[test]
    fn captured_keys_are_reported_and_not_applied() {
        let mut h = open();
        h.with(|i, window, cx| i.set_text("ab", window, cx));
        h.with(|i, _, _| i.set_capture(true));
        for key in ["up", "down", "enter", "tab", "escape"] {
            h.press(key);
        }
        use PromptKey::*;
        assert_eq!(h.keys(), [Up, Down, Accept, Complete, Dismiss]);
        assert!(!h.events.borrow().contains(&PromptInputEvent::Submit));
        assert!(!h.events.borrow().contains(&PromptInputEvent::Cancel));
        assert_eq!(h.text(), "ab");
        // Without capture, Enter submits again.
        h.with(|i, _, _| i.set_capture(false));
        h.press("enter");
        assert!(h.events.borrow().contains(&PromptInputEvent::Submit));
        assert_eq!(h.text(), "ab", "a submitting Enter adds no newline");
    }

    #[test]
    fn left_and_right_are_reported_only_when_captured_sideways() {
        let mut h = open();
        h.with(|i, window, cx| i.set_text("ab", window, cx));
        h.with(|i, _, _| i.set_capture(true));
        h.press("left");
        h.press("right");
        assert_eq!(h.keys(), [], "moves the cursor");
        h.with(|i, _, _| i.set_capture_sideways(true));
        h.press("left");
        h.press("right");
        assert_eq!(h.keys(), [PromptKey::Left, PromptKey::Right]);
        assert_eq!(h.text(), "ab");
    }

    #[test]
    fn up_in_an_empty_field_and_on_a_recalled_prompt_is_reported() {
        let mut h = open();
        h.press("up");
        assert_eq!(h.keys(), [PromptKey::Up]);
        h.with(|i, window, cx| i.recall("earlier", Vec::new(), window, cx));
        h.events.borrow_mut().clear();
        h.press("down");
        assert_eq!(h.keys(), [PromptKey::Down]);
        // An edit ends the recall: Up moves the cursor again.
        h.with(|i, window, cx| i.replace_range(7..7, "!", window, cx));
        h.events.borrow_mut().clear();
        h.press("up");
        assert_eq!(h.keys(), []);
        assert_eq!(h.text(), "earlier!");
    }

    #[test]
    fn edge_keys_report_up_on_the_first_line_and_down_on_the_last() {
        let mut h = open();
        h.with(|i, window, cx| i.set_text("one\ntwo", window, cx));
        // Off: Up and Down move the cursor.
        h.press("down");
        h.press("up");
        assert_eq!(h.keys(), []);
        h.with(|i, _, _| i.set_edge_keys(true));
        h.with(|i, window, cx| i.set_text("one\ntwo", window, cx));
        // On the last line: Down leaves; Up moves to the first line, then
        // leaves.
        h.press("down");
        h.press("up");
        h.press("up");
        assert_eq!(h.keys(), [PromptKey::Down, PromptKey::Up]);
        assert_eq!(h.text(), "one\ntwo");
    }

    #[test]
    fn mentions_are_atomic_chips_with_their_id() {
        let mut h = open();
        h.with(|i, window, cx| i.set_text("see @ma", window, cx));
        let mention = Mention {
            id: "file:///p/src/main.rs".into(),
            text: "@src/main.rs".into(),
            label: "@main.rs".into(),
        };
        let m = mention.clone();
        assert!(h.with(|i, window, cx| i.insert_mention(4..7, m, window, cx)));
        let (text, cursor, mentions) = h.cx.read(|cx| {
            let i = h.input.read(cx);
            (i.text(cx), i.cursor(cx), i.mentions(cx))
        });
        assert_eq!(text, "see @src/main.rs ");
        assert_eq!(cursor, text.len());
        assert_eq!(
            mentions,
            [MentionSpan {
                range: 4..16,
                mention: mention.clone(),
            }]
        );
        // Content round-trips with its mentions.
        let spans = mentions.clone();
        h.with(|i, window, cx| i.recall("see @src/main.rs ", spans, window, cx));
        assert_eq!(h.cx.read(|cx| h.input.read(cx).mentions(cx)), mentions);
    }
}

#[cfg(test)]
mod link_tests {
    use gpui_kit::{
        AnyWindowHandle, Bounds, ClipboardItem, Point, TestAppContext, WindowBounds, WindowOptions,
        size,
    };

    use super::*;
    use gpui_kit::test::TestWindowExt as _;

    fn urls(text: &str) -> Vec<&str> {
        link_ranges(text).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn urls_are_found_without_their_surrounding_punctuation() {
        assert_eq!(
            urls("see https://x.dev/a?b=1#c."),
            ["https://x.dev/a?b=1#c"]
        );
        assert_eq!(urls("(see http://x.dev/a)"), ["http://x.dev/a"]);
        assert_eq!(
            urls("https://en.wikipedia.org/wiki/Rust_(language), ok"),
            ["https://en.wikipedia.org/wiki/Rust_(language)"]
        );
        assert_eq!(
            urls("<https://a.io> and \"https://b.io\""),
            ["https://a.io", "https://b.io"]
        );
        assert_eq!(
            urls("line\nhttps://a.io\thttps://b.io"),
            ["https://a.io", "https://b.io"]
        );
        assert_eq!(
            urls("xhttps://a.io https:// http ftp://a.io"),
            [] as [&str; 0]
        );
    }

    fn open(links: bool) -> (TestAppContext, AnyWindowHandle, Entity<PromptInput>) {
        let mut cx = TestAppContext::single();
        let (window, input) = cx.update(|cx| {
            crate::init(crate::Appearance::Dark, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(600.), px(300.)),
                })),
                ..Default::default()
            };
            crate::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    let mut input = PromptInput::new("Message", 2, 8, window, cx);
                    input.set_links(links);
                    input
                })
            })
            .expect("open window")
        });
        cx.update_window(window, |_, window, cx| {
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.render_frame(cx);
        })
        .unwrap();
        (cx, window, input)
    }

    fn paste(cx: &mut TestAppContext, window: AnyWindowHandle, text: &str) {
        cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned())));
        cx.update_window(window, |_, window, cx| {
            window.dispatch_action(Box::new(Paste), cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn links(cx: &TestAppContext, input: &Entity<PromptInput>) -> Vec<(Range<usize>, String)> {
        cx.read(|cx| {
            input
                .read(cx)
                .state
                .read(cx)
                .tokens()
                .iter()
                .filter_map(|span| Some((span.range(), link_url(span.token())?.to_owned())))
                .collect()
        })
    }

    #[test]
    fn a_pasted_url_becomes_a_link_that_is_not_a_mention() {
        let (mut cx, window, input) = open(true);
        cx.update_window(window, |_, window, cx| {
            input.update(cx, |i, cx| i.set_text("look: ", window, cx))
        })
        .unwrap();
        paste(
            &mut cx,
            window,
            "https://github.com/happsie/coqo/pull/1, thanks",
        );
        let (text, cursor, mentions) = cx.read(|cx| {
            let i = input.read(cx);
            (i.text(cx), i.cursor(cx), i.mentions(cx))
        });
        assert_eq!(text, "look: https://github.com/happsie/coqo/pull/1, thanks");
        assert_eq!(cursor, text.len(), "the cursor ends after the paste");
        assert_eq!(
            links(&cx, &input),
            [(6..44, "https://github.com/happsie/coqo/pull/1".to_owned())]
        );
        assert_eq!(mentions, [], "a link is sent as text, not read as a file");
        // A recalled prompt gets its links back.
        cx.update_window(window, |_, window, cx| {
            input.update(cx, |i, cx| {
                i.recall("again https://a.io", Vec::new(), window, cx)
            })
        })
        .unwrap();
        assert_eq!(links(&cx, &input), [(6..18, "https://a.io".to_owned())]);
    }

    #[test]
    fn fields_without_links_paste_plain_text() {
        let (mut cx, window, input) = open(false);
        paste(&mut cx, window, "https://a.io");
        assert_eq!(cx.read(|cx| input.read(cx).text(cx)), "https://a.io");
        assert_eq!(links(&cx, &input), []);
    }
}
