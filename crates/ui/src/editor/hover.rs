// SPDX-License-Identifier: Apache-2.0

//! The hover card (#498): what is known about the code under the pointer.
//!
//! When the pointer rests on a symbol or a squiggle, the editor emits
//! [`HoverRequested`] and shows a card under it: the diagnostics there
//! (message, source and code) at once, then what the owner adds with
//! [`CodeEditor::set_hover_content`]: the language server's hover (types and
//! docs, as Markdown) and the server's quick fixes. Clicking a fix emits
//! [`QuickFixChosen`]. [`CodeEditor::show_hover`] opens it from the
//! keyboard (Next problem). The card closes when the pointer leaves both
//! the symbol and the card, and on any edit.
//!
//! The pointer's rest comes from gpui-base's hover hook (a
//! `HoverProvider`, after its short delay): Coqo's provider answers nothing
//! itself and reports the offset, and the owner asks the servers then.

use std::{cell::Cell, ops::Range, rc::Rc};

use gpui_kit::component::input::{EditorState, HoverProvider};
use gpui_kit::component::{Rope, RopeExt as _};
use gpui_kit::{
    AnyElement, App, Bounds, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Point, SharedString, StatefulInteractiveElement as _, Styled as _,
    Task, WeakEntity, Window, canvas, div, px,
};

use super::{CodeEditor, Diagnostic, word_at};
use crate::theme::ActiveTokens as _;
use crate::widgets::{Icon, TestSupportExt as _, icon, popover};

/// The card's widest and tallest.
const MAX_WIDTH: f32 = 520.;
const MAX_HEIGHT: f32 = 320.;
/// Room it wants below the code before it opens above instead.
const ROOM_BELOW: f32 = 180.;

/// The pointer rests on code (or [`CodeEditor::show_hover`] opened the
/// card): the owner asks what to add with [`CodeEditor::set_hover_content`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoverRequested {
    /// Pass back to [`CodeEditor::set_hover_content`].
    pub id: u64,
    /// The UTF-8 byte offset under the pointer.
    pub offset: usize,
    /// The span the card is about: the symbol, or the diagnostics'.
    pub range: Range<usize>,
    /// The diagnostics there (the card shows them already), worst first.
    pub diagnostics: Vec<Diagnostic>,
}

/// A quick fix a server offers for the diagnostics under the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickFix {
    pub title: SharedString,
    /// The owner's handle for it (`lsp/applyCodeAction`'s).
    pub handle: SharedString,
    /// The server's preferred fix.
    pub preferred: bool,
}

/// A quick fix was clicked in the hover card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickFixChosen {
    pub handle: SharedString,
}

/// The open card.
#[derive(Clone, Debug, PartialEq)]
pub struct HoverCard {
    pub id: u64,
    pub range: Range<usize>,
    pub diagnostics: Vec<Diagnostic>,
    /// The server's hover, Markdown.
    pub docs: Option<SharedString>,
    pub fixes: Vec<QuickFix>,
    /// Opened from the keyboard: it stays until an edit or another hover.
    keyboard: bool,
}

impl HoverCard {
    /// Whether it has anything to show.
    fn has_content(&self) -> bool {
        !self.diagnostics.is_empty() || self.docs.is_some() || !self.fixes.is_empty()
    }
}

/// The hover card's state in an editor.
#[derive(Default)]
pub(super) struct Hover {
    card: Option<HoverCard>,
    next_id: u64,
    /// The pointer in the window, as last seen over the editor.
    pointer: Rc<Cell<Option<Point<Pixels>>>>,
    /// The card's bounds in the last frame.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

/// Reports where the pointer rests; never answers itself.
struct RestReporter {
    editor: WeakEntity<CodeEditor>,
}

impl HoverProvider for RestReporter {
    fn hover(
        &self,
        _: &Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let editor = self.editor.clone();
        // The editor's state is being updated: act after it.
        window.defer(cx, move |_, cx| {
            editor.update(cx, |e, cx| e.pointer_rests(offset, cx)).ok();
        });
        Task::ready(Ok(None))
    }
}

/// Install the reporter on `state`.
pub(super) fn install(state: &Entity<EditorState>, editor: WeakEntity<CodeEditor>, cx: &mut App) {
    state.update(cx, |state, _| {
        state.lsp_mut().hover_provider = Some(Rc::new(RestReporter { editor }));
    });
}

fn contains(bounds: &Bounds<Pixels>, p: Point<Pixels>) -> bool {
    p.x >= bounds.origin.x
        && p.x < bounds.origin.x + bounds.size.width
        && p.y >= bounds.origin.y
        && p.y < bounds.origin.y + bounds.size.height
}

impl CodeEditor {
    /// The open hover card, if any.
    pub fn hover_card(&self) -> Option<&HoverCard> {
        self.hover.card.as_ref().filter(|c| c.has_content())
    }

    /// Open the card at `offset` as if the pointer rested there (Next
    /// problem): it stays until an edit or another hover.
    pub fn show_hover(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.hover.card = None;
        self.open_hover_inner(offset, None, true, cx);
    }

    /// Close the hover card.
    pub fn close_hover(&mut self, cx: &mut Context<Self>) {
        if self.hover.card.take().is_some() {
            cx.notify();
        }
    }

    /// Add the server's hover and quick fixes to card `id` (if it is still
    /// the open one). A card with nothing at all closes.
    pub fn set_hover_content(
        &mut self,
        id: u64,
        docs: Option<SharedString>,
        fixes: Vec<QuickFix>,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = self.hover.card.as_mut().filter(|c| c.id == id) else {
            return;
        };
        card.docs = docs.filter(|d| !d.trim().is_empty());
        card.fixes = fixes;
        if !card.has_content() {
            self.hover.card = None;
        }
        cx.notify();
    }

    /// Where the pointer is, from the editor's mouse moves.
    pub(super) fn track_pointer(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.hover.pointer.set(Some(position));
        // Off the card and off its span: close it.
        let Some(card) = self.hover.card.as_ref().filter(|c| !c.keyboard) else {
            return;
        };
        let on_card = self
            .hover
            .bounds
            .get()
            .is_some_and(|b| contains(&b, position));
        let on_span = self
            .span_bounds(&card.range, cx)
            .iter()
            .any(|b| contains(b, position));
        if !on_card && !on_span {
            self.close_hover(cx);
        }
    }

    /// The pointer left the editor.
    pub(super) fn pointer_left(&mut self, cx: &mut Context<Self>) {
        self.hover.pointer.set(None);
        if self.hover.card.as_ref().is_some_and(|c| !c.keyboard) {
            self.close_hover(cx);
        }
    }

    /// gpui-base's hover hook: the pointer rests over `offset`.
    fn pointer_rests(&mut self, offset: usize, cx: &mut Context<Self>) {
        let Some(pointer) = self.hover.pointer.get() else {
            return;
        };
        if self
            .hover
            .bounds
            .get()
            .is_some_and(|b| contains(&b, pointer))
        {
            return;
        }
        self.open_hover_inner(offset, Some(pointer), false, cx);
    }

    /// Open (or keep) the card for what is at `offset`; with `pointer`,
    /// only if the pointer is really over it (not past the end of a line).
    fn open_hover_inner(
        &mut self,
        offset: usize,
        pointer: Option<Point<Pixels>>,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) {
        let over = |editor: &Self, range: &Range<usize>, cx: &App| {
            pointer.is_none_or(|p| editor.span_bounds(range, cx).iter().any(|b| contains(b, p)))
        };
        let diagnostics: Vec<Diagnostic> = self
            .diagnostics_at(offset, cx)
            .into_iter()
            .filter(|d| over(self, &self.diagnostic_shown_range(d, cx), cx))
            .collect();
        let range = if let Some(first) = diagnostics.first() {
            let mut range = self.diagnostic_shown_range(first, cx);
            for d in &diagnostics[1..] {
                let r = self.diagnostic_shown_range(d, cx);
                range = range.start.min(r.start)..range.end.max(r.end);
            }
            Some(range)
        } else {
            let text = self.state.read(cx).text();
            let row = text.offset_to_point(offset.min(text.len())).row;
            let start = text.line_start_offset(row);
            let line = text.slice_line(row).to_string();
            word_at(&line, offset - start)
                .map(|r| start + r.start..start + r.end)
                .filter(|r| over(self, r, cx))
        };
        let Some(range) = range else {
            if self.hover.card.as_ref().is_some_and(|c| !c.keyboard) {
                self.close_hover(cx);
            }
            return;
        };
        if let Some(card) = &self.hover.card
            && card.range == range
            && card.diagnostics == diagnostics
        {
            return;
        }
        self.hover.next_id += 1;
        let id = self.hover.next_id;
        self.hover.card = Some(HoverCard {
            id,
            range: range.clone(),
            diagnostics: diagnostics.clone(),
            docs: None,
            fixes: Vec::new(),
            keyboard,
        });
        cx.notify();
        cx.emit(HoverRequested {
            id,
            offset,
            range,
            diagnostics,
        });
    }

    /// The on-screen bounds of `range`, one per line it covers.
    fn span_bounds(&self, range: &Range<usize>, cx: &App) -> Vec<Bounds<Pixels>> {
        let state = self.state.read(cx);
        let text = state.text();
        let len = text.len();
        let (start, end) = (range.start.min(len), range.end.min(len));
        let first = text.offset_to_point(start).row;
        let last = text.offset_to_point(end).row;
        (first..=last)
            .filter_map(|row| {
                let a = start.max(text.line_start_offset(row));
                let b = end.min(text.line_end_offset(row));
                state.range_to_bounds(&(a..b.max(a)))
            })
            .collect()
    }

    /// The card, placed under (or above) its span.
    pub(super) fn render_hover(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = self.hover_card()?.clone();
        let frame = self.overlays.frame()?;
        let span = self.span_bounds(&card.range, cx);
        let (first, last) = (span.first()?, span.last()?);
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let left = (first.origin.x - frame.origin.x)
            .min(frame.size.width - px(MAX_WIDTH).min(frame.size.width - px(8.)) - px(8.))
            .max(px(4.));
        let below = last.origin.y + last.size.height - frame.origin.y;
        let above = first.origin.y - frame.origin.y;
        if below < px(0.) || above > frame.size.height {
            // Scrolled away.
            return None;
        }
        let room_below = frame.size.height - below;
        let bounds = self.hover.bounds.clone();
        bounds.set(None);
        let mut body = div()
            .id("hover-card-body")
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .max_h(px(MAX_HEIGHT))
            .overflow_y_scroll();
        for (ix, d) in card.diagnostics.iter().enumerate() {
            let color = d.severity.color(cx);
            let detail: Vec<&str> = [d.source.as_deref(), d.code.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            body = body.child(
                div()
                    .id(ElementId::NamedInteger(
                        "hover-diagnostic".into(),
                        ix as u64,
                    ))
                    .test_support()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .mt(px(5.))
                            .size(px(7.))
                            .flex_none()
                            .rounded_full()
                            .bg(color),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(m.text_md)
                                    .text_color(p.text.hsla())
                                    .child(d.message.clone()),
                            )
                            .child(
                                div()
                                    .text_size(m.text_xs)
                                    .text_color(p.text_subtle.hsla())
                                    .child(SharedString::from(
                                        std::iter::once(d.severity.label())
                                            .chain(detail)
                                            .collect::<Vec<_>>()
                                            .join(" · "),
                                    )),
                            ),
                    ),
            );
        }
        if !card.fixes.is_empty() {
            let mut fixes = div().flex().flex_col().gap(px(2.));
            for (ix, fix) in card.fixes.iter().enumerate() {
                let handle = fix.handle.clone();
                fixes = fixes.child(
                    div()
                        .id(ElementId::NamedInteger("hover-fix".into(), ix as u64))
                        .test_support()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .text_size(m.text_sm)
                        .text_color(p.text.hsla())
                        .hover(|d| d.bg(p.surface_selected.hsla()))
                        .child(icon(Icon::Wrench, px(13.), p.sage.hsla()))
                        .child(fix.title.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_hover(cx);
                            cx.emit(QuickFixChosen {
                                handle: handle.clone(),
                            });
                        })),
                );
            }
            body = body.child(fixes);
        }
        if let Some(docs) = &card.docs {
            let docs = div()
                .id("hover-docs")
                .test_support()
                .text_size(m.text_sm)
                .text_color(p.text_muted.hsla())
                .child(crate::text::markdown(
                    ("hover-docs-text", card.id as usize),
                    docs.clone(),
                ));
            body = body.child(if card.diagnostics.is_empty() && card.fixes.is_empty() {
                docs.into_any_element()
            } else {
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(p.border.hsla())
                    .child(docs)
                    .into_any_element()
            });
        }
        let card_el = popover(cx)
            .id("hover-card")
            .test_support()
            .absolute()
            .left(left)
            .max_w(px(MAX_WIDTH).min(frame.size.width - px(8.)))
            .min_w(px(160.).min(frame.size.width - px(8.)))
            .occlude()
            .on_mouse_move(cx.listener(|this, e: &gpui_kit::MouseMoveEvent, _, cx| {
                this.hover.pointer.set(Some(e.position));
                cx.stop_propagation();
            }))
            .child(
                canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(body);
        let card_el = if room_below < px(ROOM_BELOW) && above > room_below {
            card_el.bottom(frame.size.height - above + px(2.))
        } else {
            card_el.top(below + px(2.))
        };
        Some(card_el.into_any_element())
    }
}
