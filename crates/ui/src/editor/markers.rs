// SPDX-License-Identifier: Apache-2.0

//! Markers on code and a view anchored to it (issue #74, design board 2).
//!
//! - **Markers** ([`CodeEditor::set_markers`]): a bar in the gutter strip, a
//!   band behind the marked lines and a diamond in the gap between the line
//!   numbers and the code, on the first line. The diamond is a button: a click
//!   emits [`MarkerClicked`]. A marker with `pulse` set (an agent waits for
//!   it) has a stronger band and a pulsing diamond. Marker ranges follow
//!   edits like the editor's decorations ([`CodeEditor::marker_range`]).
//!   A marker with a `label` (a walkthrough step's number, #100) shows it
//!   on a small badge in the marker's colour instead of the diamond, and
//!   one with an `icon` (a review thread's speech bubble, #258) that icon.
//! - **Stacks** (#260): markers that start on the same line share the gap.
//!   Only one glyph is drawn there, the stack's *face*: the marker whose
//!   overlay is open, else the one of the highest `priority` (the earliest
//!   set among equals). A small dot in the next marker's colour says that
//!   more are under it, and a click on the face while its overlay is open
//!   reports the next marker of the stack, so repeated clicks cycle through
//!   them. Bands and strips are drawn for every marker.
//! - **The ask button** ([`CodeEditor::set_ask_enabled`], #229): a speech
//!   bubble in the same gap, on the line under the mouse and on the first
//!   line of the selection while the editor has the keyboard. A click emits
//!   [`AskClicked`] with the lines to ask about, and whether Alt (Option)
//!   was held: the owner's second action there (a review comment, #311).
//!   [`CodeEditor::set_ask_tip`] gives it a tooltip that says so (#248).
//!   It hides on a marked line and while the overlay is open, unless
//!   [`CodeEditor::set_ask_beside_markers`] is on (the skeleton review,
//!   #752): then it shows there too, just left of the marker.
//! - **The overlay** ([`CodeEditor::set_overlay`]): one view (the question
//!   popover) drawn over the code, below the lines of a marker with a caret
//!   pointing at them, or above them when it only fits there; or at the
//!   top of the editor. A card too tall for the editor beside its lines (a
//!   laptop screen) goes below them and takes the rest of the editor, which
//!   scrolls the lines to the top; its content scrolls inside it, and
//!   [`CodeEditor::overlay_room`] tells the view its height. The side is
//!   chosen when it opens, moves to other lines or changes size, never
//!   while scrolling (#579). It moves with
//!   scrolling and edits, and blocks the mouse from the code under it. At
//!   [`OverlayAnchor::Tracked`] lines it follows edits like a marker (the
//!   ask popover, #248).
//!
//! Positions come from the editor's last layout and the current scroll
//! offset (the `overlay_geometry` patch of gpui-base, ADR 0008).

use std::{cell::Cell, ops::Range, rc::Rc};

use gpui_kit::component::input::{
    GutterDecoration, GutterDecorationCollection, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle, Rope, RopeExt as _,
};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, AnyView, App, Bounds, ClickEvent, Context, ElementId,
    FontWeight, Hsla, InteractiveElement as _, IntoElement as _, ParentElement as _, Pixels,
    SharedString, Size, StatefulInteractiveElement as _, Styled as _, Window, canvas, div,
    prelude::FluentBuilder as _, pulsating_between, px,
};

use super::{CODE_LINE_HEIGHT, CodeEditor, GUTTER_GAP, REVEAL_FRAMES};
use crate::{
    theme::ActiveTokens as _,
    widgets::{Icon, TestSupportExt as _, icon},
};

/// Opacity of the band behind marked lines (board 2: sand at 13%).
const BAND: f32 = 0.13;
/// …and while an agent waits for the marker's question.
const BAND_PULSE: f32 = 0.2;
/// The diamond's size.
const DIAMOND: f32 = 9.;
/// The height (and least width) of a labelled marker's badge.
const LABEL_BADGE: f32 = 16.;
/// The size of a marker's icon.
const ICON: f32 = 13.;
/// The dot on a stack's face that says more markers are under it.
const STACK_DOT: f32 = 7.;
/// Space between the marked lines and the overlay, where its caret sits.
pub(super) const OVERLAY_GAP: f32 = 8.;
/// The overlay keeps this far from the editor's edges.
pub(super) const OVERLAY_MARGIN: f32 = 12.;
/// The least height of an overlay squeezed by the lines it is about.
const OVERLAY_MIN_HEIGHT: f32 = 120.;
/// The least share of the editor's height a card taller than the editor
/// gets under its lines: under more lines than leave it that, the first of
/// them scroll out of view.
const OVERLAY_MIN_SHARE: f32 = 0.6;
/// The least a squeezed card gets, its lines scrolling out of view in an
/// editor shorter than that and them: less is too little to use (a header,
/// a title, a few lines and the buttons).
const OVERLAY_USABLE: f32 = 260.;
/// A card this much over the editor's height still counts as fitting it: a
/// view that caps its body to the room it was told (`overlay_room`) can come
/// out a little over, and must not flip between the two placements.
const OVERLAY_SLACK: f32 = 24.;
/// Layout snaps each edge to device pixels, so a card's measured height can
/// come out a pixel different as scrolling moves it: a change this small is
/// not new content, and keeps where the card was put.
const OVERLAY_SNAP: f32 = 1.5;
/// Widest overlay (board 2: 620 px).
const OVERLAY_MAX_WIDTH: f32 = 620.;
/// The caret's size and where it sits from the overlay's left edge.
const CARET: f32 = 16.;
const CARET_LEFT: f32 = 40.;

/// A marker on code. See the module docs.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeMarker {
    /// The owner's id for it, reported by [`MarkerClicked`].
    pub id: u64,
    /// UTF-8 byte range; every line it touches is marked.
    pub range: Range<usize>,
    pub color: Hsla,
    /// Draw attention: a stronger band and a pulsing diamond.
    pub pulse: bool,
    /// A short label (a step number) drawn on a badge instead of the
    /// diamond.
    pub label: Option<SharedString>,
    /// An icon drawn instead of the diamond (without a `label`).
    pub icon: Option<Icon>,
    /// Which marker shows when several start on one line: the highest.
    pub priority: u8,
    /// The band's opacity, instead of the default (13 %, 20 % with
    /// `pulse`); 0 draws none.
    pub band: Option<f32>,
    /// A thin rounded outline around the marked lines in this colour, over
    /// the band (a walkthrough's active step, #529).
    pub outline: Option<Hsla>,
}

impl Default for CodeMarker {
    fn default() -> Self {
        Self {
            id: 0,
            range: 0..0,
            color: Hsla::default(),
            pulse: false,
            label: None,
            icon: None,
            priority: 0,
            band: None,
            outline: None,
        }
    }
}

/// A marker's diamond was clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkerClicked(pub u64);

/// The ask button's chip, in pixels; the button's hit area is the gutter gap
/// wide and a line tall.
const ASK_CHIP: f32 = 18.;

/// The ask button was clicked: ask about these lines (0-based, `end`
/// exclusive).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskClicked {
    pub lines: Range<usize>,
    /// Alt (Option on macOS) was held: the owner's second action on the
    /// lines, if it has one (a file tab's review comment, #311).
    pub alt: bool,
}

/// Where [`CodeEditor::set_overlay`] puts its view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayAnchor {
    /// At the lines of this marker. If the marker is gone, at the top.
    Marker(u64),
    /// At these lines (0-based, `end` exclusive), as they are now.
    Lines { start: usize, end: usize },
    /// At these lines (0-based, `end` exclusive), following the edits made
    /// since, as a marker does: [`CodeEditor::overlay_anchor`] reports where
    /// they are now.
    Tracked { start: usize, end: usize },
    /// At the top of the editor.
    Top,
}

struct MarkerState {
    marker: CodeMarker,
    gutter: GutterDecorationCollection,
}

struct Overlay {
    anchor: OverlayAnchor,
    view: AnyView,
    /// The overlay's size in the last frame.
    size: Rc<Cell<Option<Size<Pixels>>>>,
    /// For [`OverlayAnchor::Tracked`]: the lines' text, following edits (an
    /// invisible decoration, as a marker's range is a gutter decoration).
    tracked: Option<RangeDecorationCollection>,
    /// The view fits its content to [`CodeEditor::overlay_room`], its
    /// buttons in sight ([`CodeEditor::set_shrinking_overlay`]).
    shrinks: bool,
}

/// The markers and the overlay of one editor.
#[derive(Default)]
pub(super) struct Overlays {
    markers: Vec<MarkerState>,
    overlay: Option<Overlay>,
    /// The editor's bounds in the last frame.
    frame: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Whether the ask button shows.
    ask: bool,
    /// Whether it also shows on marked lines (beside the marker) and while
    /// the overlay is open.
    ask_beside_markers: bool,
    /// The ask button's tooltip.
    ask_tip: Option<SharedString>,
    /// The line under the mouse.
    hovered: Option<usize>,
    /// A marker to scroll near the top once laid out, and the frames left
    /// to wait for that.
    scroll_to: Option<(u64, usize)>,
    /// The height the overlay may take, as placed in the last frame.
    room: Cell<Option<Pixels>>,
    /// The rows of room below the text given to the editor for the overlay
    /// (`None`: the editor's own, half the viewport).
    extra_rows: Option<usize>,
    /// Where the overlay was put, once it was measured.
    placement: Option<Placement>,
}

/// Which side of its lines the overlay is on, and the height that was for.
///
/// Decided when the overlay opens, moves to other lines or changes size,
/// never from a scroll: the room on each side changes as the lines scroll,
/// so deciding again then flips the card between the two sides, and with
/// it the room it needs and the scroll range (#579).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placement {
    anchor: OverlayAnchor,
    /// The content's height (not capped).
    height: Pixels,
    /// Above its lines; else below them, the editor scrolling to show it.
    above: bool,
    /// The height it was squeezed into, its content scrolling: a card
    /// taller than the viewport, below its lines.
    room: Option<Pixels>,
}

impl Overlays {
    /// The editor's bounds in the last frame.
    pub(super) fn frame(&self) -> Option<Bounds<Pixels>> {
        self.frame.get()
    }

    /// The rows of room below the text given to the editor for the overlay.
    #[cfg(test)]
    pub(super) fn extra_rows(&self) -> Option<usize> {
        self.extra_rows
    }
}

/// The lines `range` touches in `text`: the line of its start up to the
/// line of its last byte (an empty range is its line).
fn lines_of(text: &Rope, range: &Range<usize>) -> Range<usize> {
    let len = text.len();
    let first = text.offset_to_point(range.start.min(len)).row;
    let last = if range.end > range.start {
        text.offset_to_point((range.end - 1).min(len)).row
    } else {
        first
    };
    first..last.max(first) + 1
}

/// Markers (id, first line, priority, in the order set) grouped by their
/// first line, top to bottom; each stack in its glyphs' order: the highest
/// priority first, then as set.
fn stacks(markers: &[(u64, usize, u8)]) -> Vec<Vec<u64>> {
    let mut lines: Vec<usize> = markers.iter().map(|(_, line, _)| *line).collect();
    lines.sort_unstable();
    lines.dedup();
    lines
        .into_iter()
        .map(|line| {
            let mut stack: Vec<(u64, u8)> = markers
                .iter()
                .filter(|(_, l, _)| *l == line)
                .map(|(id, _, priority)| (*id, *priority))
                .collect();
            // Stable: equals keep the order they were set in.
            stack.sort_by_key(|m| std::cmp::Reverse(m.1));
            stack.into_iter().map(|(id, _)| id).collect()
        })
        .collect()
}

/// Which marker of `stack` shows: the one whose overlay is `open`, else the
/// first.
fn face_of(stack: &[u64], open: Option<u64>) -> usize {
    open.and_then(|open| stack.iter().position(|id| *id == open))
        .unwrap_or(0)
}

impl CodeEditor {
    /// Replace the markers. A marker whose id was already shown is moved to
    /// its new range (pass [`marker_range`](Self::marker_range) to keep it
    /// where edits took it).
    pub fn set_markers(&mut self, markers: Vec<CodeMarker>, cx: &mut Context<Self>) {
        let mut old = std::mem::take(&mut self.overlays.markers);
        for marker in markers {
            let marks = vec![GutterDecoration::new(marker.range.clone()).with_color(marker.color)];
            let gutter = match old.iter().position(|m| m.marker.id == marker.id) {
                Some(ix) => {
                    let kept = old.swap_remove(ix);
                    kept.gutter.set(marks, cx);
                    kept.gutter
                }
                None => self.state.update(cx, |state, cx| {
                    state.create_gutter_decorations_collection(marks, cx)
                }),
            };
            self.overlays.markers.push(MarkerState { marker, gutter });
        }
        for gone in old {
            gone.gutter.dispose(cx);
        }
        cx.notify();
    }

    /// The markers, in the order they were set.
    pub fn markers(&self) -> Vec<CodeMarker> {
        self.overlays
            .markers
            .iter()
            .map(|m| m.marker.clone())
            .collect()
    }

    /// Where marker `id` is now: its range after the edits since it was set.
    pub fn marker_range(&self, id: u64, cx: &App) -> Option<Range<usize>> {
        let marker = self.overlays.markers.iter().find(|m| m.marker.id == id)?;
        marker.gutter.get_ranges(cx).into_iter().next()
    }

    /// The lines (0-based, end exclusive) each marker is on now.
    pub fn marker_lines(&self, cx: &App) -> Vec<(u64, Range<usize>)> {
        let text = self.state.read(cx).text();
        self.overlays
            .markers
            .iter()
            .filter_map(|m| {
                let range = m.gutter.get_ranges(cx).into_iter().next()?;
                Some((m.marker.id, lines_of(text, &range)))
            })
            .collect()
    }

    /// The markers grouped by the line they start on, top to bottom, each
    /// stack in its glyphs' order (see the module docs); the first of each
    /// shows unless another's overlay is open.
    pub fn marker_stacks(&self, cx: &App) -> Vec<Vec<u64>> {
        let text = self.state.read(cx).text();
        let markers: Vec<(u64, usize, u8)> = self
            .overlays
            .markers
            .iter()
            .filter_map(|m| {
                let range = m.gutter.get_ranges(cx).into_iter().next()?;
                Some((m.marker.id, lines_of(text, &range).start, m.marker.priority))
            })
            .collect();
        stacks(&markers)
    }

    /// The 0-based line of byte `offset`.
    pub fn line_of(&self, offset: usize, cx: &App) -> usize {
        let text = self.state.read(cx).text();
        text.offset_to_point(offset.min(text.len())).row
    }

    /// The byte offset where 0-based `line` starts (the end of the text past
    /// the last line).
    pub fn line_start(&self, line: usize, cx: &App) -> usize {
        let text = self.state.read(cx).text();
        if line >= text.lines_len() {
            text.len()
        } else {
            text.line_start_offset(line)
        }
    }

    /// Show `view` over the code at `anchor`, replacing any other.
    pub fn set_overlay(&mut self, anchor: OverlayAnchor, view: AnyView, cx: &mut Context<Self>) {
        let same = self
            .overlays
            .overlay
            .as_ref()
            .is_some_and(|o| o.view.entity_id() == view.entity_id());
        let size = match self.overlays.overlay.take() {
            Some(o) => {
                if let Some(tracked) = o.tracked {
                    tracked.dispose(cx);
                }
                if same { o.size } else { Rc::default() }
            }
            None => Rc::default(),
        };
        let tracked = match anchor {
            OverlayAnchor::Tracked { start, end } => {
                let range = self.line_start(start, cx)..self.line_start(end.max(start + 1), cx);
                let mark = RangeDecoration::new(range)
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(Hsla::transparent_black());
                Some(self.state.update(cx, |state, cx| {
                    state.create_range_decorations_collection(vec![mark], cx)
                }))
            }
            _ => None,
        };
        self.overlays.overlay = Some(Overlay {
            anchor,
            view,
            size,
            tracked,
            shrinks: false,
        });
        if !same {
            self.overlays.placement = None;
        }
        cx.notify();
    }

    /// [`Self::set_overlay`] for a view that fits its content to
    /// [`Self::overlay_room`], scrolling only its body so its buttons stay in
    /// sight (the walkthrough's step card). Too tall to show whole with its
    /// lines in view, it is squeezed under them; any other view is shown
    /// whole, the editor scrolling the lines out of view, unless it is
    /// taller than the editor, as a scrolling card it could not use.
    pub fn set_shrinking_overlay(
        &mut self,
        anchor: OverlayAnchor,
        view: AnyView,
        cx: &mut Context<Self>,
    ) {
        self.set_overlay(anchor, view, cx);
        if let Some(overlay) = self.overlays.overlay.as_mut() {
            overlay.shrinks = true;
        }
    }

    /// Remove the overlay.
    pub fn clear_overlay(&mut self, cx: &mut Context<Self>) {
        if let Some(overlay) = self.overlays.overlay.take() {
            if let Some(tracked) = overlay.tracked {
                tracked.dispose(cx);
            }
            cx.notify();
        }
    }

    /// Move an [`OverlayAnchor::Tracked`] overlay to where edits took its
    /// lines (after every edit, before it is reported). An overlay whose
    /// text was deleted stays where it was.
    pub(super) fn follow_edits(&mut self, cx: &mut Context<Self>) {
        let Some(overlay) = self.overlays.overlay.as_mut() else {
            return;
        };
        let Some(range) = overlay
            .tracked
            .as_ref()
            .and_then(|t| t.get_ranges(cx).into_iter().next())
        else {
            return;
        };
        let lines = lines_of(self.state.read(cx).text(), &range);
        let anchor = OverlayAnchor::Tracked {
            start: lines.start,
            end: lines.end,
        };
        if overlay.anchor != anchor {
            overlay.anchor = anchor;
            cx.notify();
        }
    }

    /// The height the overlay was given in the current frame, when its
    /// content is taller (it scrolls past it), so a view can scroll only its
    /// body and keep its buttons in sight. `None` while the content fits, or
    /// before it was placed: the view then shows all of it, which is how the
    /// editor learns its height.
    pub fn overlay_room(&self) -> Option<Pixels> {
        self.overlays.overlay.as_ref()?;
        self.overlays.room.get()
    }

    /// Where the overlay is, if one is shown.
    pub fn overlay_anchor(&self) -> Option<OverlayAnchor> {
        self.overlays.overlay.as_ref().map(|o| o.anchor)
    }

    /// The top of 0-based `line` relative to the editor's top, as the next
    /// frame lays it out; `None` before the first layout or while it is
    /// folded away.
    pub fn line_top(&self, line: usize, cx: &App) -> Option<Pixels> {
        let frame = self.overlays.frame.get()?;
        let state = self.state.read(cx);
        let text = state.text_bounds()?;
        Some(text.origin.y - frame.origin.y + state.line_top(line)?)
    }

    /// Show the ask button (on the hovered line and the selection).
    pub fn set_ask_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.overlays.ask != enabled {
            self.overlays.ask = enabled;
            cx.notify();
        }
    }

    /// Show the ask button on marked lines too, just left of the marker,
    /// and while the overlay is open: for an owner where every line can be
    /// commented on, marked or not (the skeleton review, #752).
    pub fn set_ask_beside_markers(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.overlays.ask_beside_markers != on {
            self.overlays.ask_beside_markers = on;
            cx.notify();
        }
    }

    /// The ask button's tooltip (none by default).
    pub fn set_ask_tip(&mut self, tip: Option<SharedString>, cx: &mut Context<Self>) {
        if self.overlays.ask_tip != tip {
            self.overlays.ask_tip = tip;
            cx.notify();
        }
    }

    /// The ask button's tooltip.
    pub fn ask_tip(&self) -> Option<&SharedString> {
        self.overlays.ask_tip.as_ref()
    }

    /// The lines of the primary selection (0-based, `end` exclusive): what
    /// the user asks about. A selection ending at the start of a line leaves
    /// that line out.
    pub fn selected_lines(&self, cx: &App) -> Range<usize> {
        let state = self.state.read(cx);
        let range = self.selections(cx).first().cloned().unwrap_or(0..0);
        lines_of(state.text(), &range)
    }

    /// The line at `y` in the window, if it is a line of the text on screen.
    pub(super) fn hover_at(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let line = self.line_at(y, cx);
        if line != self.overlays.hovered {
            self.overlays.hovered = line;
            if self.overlays.ask {
                cx.notify();
            }
        }
    }

    fn line_at(&self, y: Pixels, cx: &App) -> Option<usize> {
        let frame = self.overlays.frame.get()?;
        if y < frame.origin.y || y >= frame.origin.y + frame.size.height {
            return None;
        }
        let state = self.state.read(cx);
        let text = state.text_bounds()?;
        let rel = y - text.origin.y;
        let lines = self.visible_lines(cx)?;
        let count = state.text().lines_len();
        lines.filter(|l| *l < count).find(|&l| {
            state
                .line_top(l)
                .is_some_and(|top| top <= rel && rel < top + px(CODE_LINE_HEIGHT))
        })
    }

    /// Scroll so marker `id`'s first line sits near the top of the editor,
    /// leaving the room below it for an overlay. Waits for the first layout.
    pub fn scroll_marker_to_top(&mut self, id: u64, cx: &mut Context<Self>) {
        self.overlays.scroll_to = Some((id, REVEAL_FRAMES));
        cx.notify();
    }

    /// Apply [`Self::scroll_marker_to_top`] once the editor was laid out.
    fn scroll_pending_marker(&mut self, cx: &mut Context<Self>) {
        let Some((id, frames)) = self.overlays.scroll_to.take() else {
            return;
        };
        let Some(range) = self.marker_range(id, cx) else {
            return;
        };
        let line = self.line_of(range.start, cx);
        match self.state.read(cx).line_top(line) {
            Some(top) => {
                // Two lines of context above it.
                let delta = f64::from(2. * CODE_LINE_HEIGHT - f32::from(top));
                self.state.update(cx, |state, cx| {
                    let y = (state.scroll_y_f64() + delta).min(0.);
                    state.set_scroll_y_f64(y, cx);
                });
            }
            None if frames > 0 => {
                self.overlays.scroll_to = Some((id, frames - 1));
                cx.notify();
            }
            None => {}
        }
    }

    /// Give the editor `rows` of room below the last line (or its own
    /// default), so a card hanging below the text can be scrolled to.
    fn set_room_below(&mut self, rows: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlays.extra_rows != rows {
            self.overlays.extra_rows = rows;
            self.state.update(cx, |state, cx| {
                state.set_scroll_beyond_last_line(rows, window, cx)
            });
        }
    }

    /// The measuring element and the markers' and overlay's elements, drawn
    /// over the editor.
    pub(super) fn render_overlays(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.scroll_pending_marker(cx);
        let frame = self.overlays.frame.clone();
        let mut elements = vec![
            canvas(move |bounds, _, _| frame.set(Some(bounds)), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .into_any_element(),
        ];
        if self.overlays.overlay.is_none() {
            // The card closed: its room goes, and the offset clamps.
            self.overlays.placement = None;
            self.set_room_below(None, window, cx);
        }
        if self.overlays.markers.is_empty() && self.overlays.overlay.is_none() && !self.overlays.ask
        {
            return elements;
        }
        let geometry = {
            let state = self.state.read(cx);
            match (
                self.overlays.frame.get(),
                state.text_bounds(),
                state.gutter_width(),
            ) {
                (Some(frame), Some(text), Some(gutter)) => Some((frame, text, gutter)),
                _ => None,
            }
        };
        let Some((frame, text_bounds, gutter)) = geometry else {
            // Not laid out yet: place them on the next frame.
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            return elements;
        };
        let line_height = px(CODE_LINE_HEIGHT);
        let dx = text_bounds.origin.x - frame.origin.x;
        let dy = text_bounds.origin.y - frame.origin.y;
        let height = frame.size.height;
        let state = self.state.read(cx);
        let text = state.text();
        // Each marker's lines, as tops and bottoms in the editor.
        let placed: Vec<(CodeMarker, usize, Pixels, Pixels)> = self
            .overlays
            .markers
            .iter()
            .filter_map(|m| {
                let range = m.gutter.get_ranges(cx).into_iter().next()?;
                let lines = lines_of(text, &range);
                let top = dy + state.line_top(lines.start)?;
                // Down to the next line's top, so a wrapped last line is
                // inside; the last line's own height at the end of the text.
                let bottom = state
                    .line_top(lines.end)
                    .map(|t| dy + t)
                    .or_else(|| state.line_top(lines.end - 1).map(|t| dy + t + line_height))
                    .map_or(top + line_height, |b| b.max(top + line_height));
                Some((m.marker.clone(), lines.start, top, bottom))
            })
            .collect();
        let open = match self.overlays.overlay.as_ref().map(|o| o.anchor) {
            Some(OverlayAnchor::Marker(id)) => Some(id),
            _ => None,
        };
        let stacks = stacks(
            &placed
                .iter()
                .map(|(m, line, ..)| (m.id, *line, m.priority))
                .collect::<Vec<_>>(),
        );

        for (marker, _, top, bottom) in &placed {
            if *bottom < px(0.) || *top > height {
                continue;
            }
            let band = marker
                .band
                .unwrap_or(if marker.pulse { BAND_PULSE } else { BAND });
            if band > 0. || marker.outline.is_some() {
                elements.push(
                    div()
                        .absolute()
                        .left(dx)
                        .right(px(10.))
                        .top(*top)
                        .h(*bottom - *top)
                        .rounded_r(px(8.))
                        .bg(marker.color.opacity(band))
                        .when_some(marker.outline, |this, outline| {
                            this.border_1().border_color(outline).rounded(px(6.))
                        })
                        .into_any_element(),
                );
            }
        }
        for stack in &stacks {
            let face = face_of(stack, open);
            let Some((marker, _, top, _)) = placed.iter().find(|(m, ..)| m.id == stack[face])
            else {
                continue;
            };
            if *top + line_height < px(0.) || *top > height {
                continue;
            }
            let glyph = if let Some(label) = &marker.label {
                // A step number: a badge in the gap.
                div()
                    .min_w(px(LABEL_BADGE))
                    .h(px(LABEL_BADGE))
                    .px(px(2.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(marker.color)
                    .text_color(cx.tokens().palette.panel.hsla())
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .child(label.clone())
                    .into_any_element()
            } else if let Some(glyph) = marker.icon {
                icon(glyph, px(ICON), marker.color).into_any_element()
            } else if marker.pulse {
                let diamond = icon(Icon::MarkerDiamond, px(DIAMOND), marker.color);
                diamond
                    .with_animation(
                        ElementId::NamedInteger("code-marker-pulse".into(), marker.id),
                        Animation::new(std::time::Duration::from_millis(1400))
                            .repeat()
                            .with_easing(pulsating_between(0.35, 1.)),
                        |diamond, delta| diamond.opacity(delta),
                    )
                    .into_any_element()
            } else {
                icon(Icon::MarkerDiamond, px(DIAMOND), marker.color).into_any_element()
            };
            let id = marker.id;
            let next = stack[(face + 1) % stack.len()];
            // With its overlay open, a click shows the next one under it.
            let clicked = if stack.len() > 1 && open == Some(id) {
                next
            } else {
                id
            };
            let under = placed
                .iter()
                .find(|(m, ..)| stack.len() > 1 && m.id == next)
                .map(|(next, ..)| {
                    div()
                        .id(ElementId::NamedInteger("code-marker-more".into(), id))
                        .test_support()
                        .absolute()
                        .top(px(1.))
                        .right(px(1.))
                        .size(px(STACK_DOT))
                        .rounded_full()
                        .border_1()
                        .border_color(cx.tokens().palette.ground.hsla())
                        .bg(next.color.opacity(1.))
                });
            elements.push(
                div()
                    .id(ElementId::NamedInteger("code-marker".into(), id))
                    .test_support()
                    .absolute()
                    .left(dx + gutter - px(GUTTER_GAP))
                    .top(*top)
                    .w(px(GUTTER_GAP))
                    .h(line_height)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .occlude()
                    .child(glyph)
                    .children(under)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(MarkerClicked(clicked))))
                    .into_any_element(),
            );
        }

        // The ask button: on the hovered line, else (with the keyboard in
        // the editor) the selection's first line; not over a diamond, but
        // beside it when asked to (#752).
        let focused = gpui_kit::Focusable::focus_handle(self.state.read(cx), cx).is_focused(window);
        let selected = self.selected_lines(cx);
        let beside = self.overlays.ask_beside_markers;
        let ask_line = self
            .overlays
            .hovered
            .or_else(|| focused.then_some(selected.start))
            .filter(|_| self.overlays.ask && (beside || self.overlays.overlay.is_none()));
        if let Some(line) = ask_line {
            let state = self.state.read(cx);
            let marked = placed.iter().any(|(_, _, top, _)| {
                state
                    .line_top(line)
                    .is_some_and(|t| (dy + t - *top).abs() < px(1.))
            });
            let left = if marked {
                dx + gutter - px(2. * GUTTER_GAP)
            } else {
                dx + gutter - px(GUTTER_GAP)
            };
            if let Some(top) = state.line_top(line).map(|t| dy + t)
                && (!marked || beside)
                && top >= px(0.)
                && top < height
            {
                let lines = if selected.contains(&line) {
                    selected.clone()
                } else {
                    line..line + 1
                };
                let p = &cx.tokens().palette;
                let tip = self.overlays.ask_tip.clone();
                elements.push(
                    div()
                        .id("code-ask")
                        .test_support()
                        .absolute()
                        .left(left)
                        .top(top)
                        .w(px(GUTTER_GAP))
                        .h(line_height)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .occlude()
                        .child(
                            // A filled chip, so it stands out from the
                            // line numbers around it (#606).
                            div()
                                .id("code-ask-chip")
                                .test_support()
                                .size(px(ASK_CHIP))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(p.blue.alpha(0.6))
                                .bg(p.blue.alpha(0.28))
                                .hover(|d| d.bg(p.blue.alpha(0.5)))
                                .child(icon(Icon::MessageCircle, px(13.), p.text.hsla())),
                        )
                        .when_some(tip, |d, tip| {
                            d.tooltip(move |_, cx| crate::widgets::tooltip(tip.clone(), cx))
                        })
                        .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                            cx.emit(AskClicked {
                                lines: lines.clone(),
                                alt: event.modifiers().alt,
                            })
                        }))
                        .into_any_element(),
                );
            }
        }

        // What the overlay needs of the editor: rows of room below the text,
        // and how far to scroll to show it now.
        let mut room_rows = None;
        let mut reveal_by = None;
        let mut measuring = false;
        let mut placement = None;
        if let Some(overlay) = &self.overlays.overlay {
            let state = self.state.read(cx);
            let target = match overlay.anchor {
                OverlayAnchor::Marker(id) => placed
                    .iter()
                    .find(|(m, ..)| m.id == id)
                    .map(|(_, _, top, bottom)| (*top, *bottom)),
                OverlayAnchor::Lines { start, end } | OverlayAnchor::Tracked { start, end } => {
                    state.line_top(start).map(|t| {
                        let top = dy + t;
                        let bottom = state
                            .line_top(end.max(start + 1) - 1)
                            .map_or(top + line_height, |t| dy + t + line_height);
                        (top, bottom.max(top + line_height))
                    })
                }
                OverlayAnchor::Top => None,
            };
            let left = (dx + gutter).min(frame.size.width - px(OVERLAY_MARGIN + 200.));
            let left = left.max(px(OVERLAY_MARGIN));
            let width = (frame.size.width - left - px(OVERLAY_MARGIN)).min(px(OVERLAY_MAX_WIDTH));
            // Its height without a limit (the content's).
            let measured = overlay.size.get().map(|s| s.height).unwrap_or(px(0.));
            let full = (height - px(2. * OVERLAY_MARGIN)).max(px(OVERLAY_MIN_HEIGHT));
            // A card that fits the viewport is never squeezed; a taller one
            // takes the viewport and its content scrolls.
            let fits = |h: Pixels| h <= full + px(OVERLAY_SLACK);
            let shown_of = |h: Pixels| if fits(h) { h } else { full };
            measuring = measured <= px(0.);
            let mut max_height = None;
            let (top, shown, caret) = match target {
                Some((top, bottom)) => {
                    let below = bottom + px(OVERLAY_GAP);
                    let room_below = height - below - px(OVERLAY_MARGIN);
                    let room_above = top - px(OVERLAY_GAP + OVERLAY_MARGIN);
                    let kept = self
                        .overlays
                        .placement
                        .filter(|p| p.anchor == overlay.anchor);
                    // Settled once measured and any scroll asked for is done.
                    let settled = !measuring && self.overlays.scroll_to.is_none();
                    // Below the lines if it fits there, else above if it
                    // fits there, else below with the editor scrolling to
                    // show it and the lines (the room it needs is added to
                    // the range). A card taller than the viewport leaves
                    // beside its lines goes below too, and takes all of it
                    // but the lines, which the editor scrolls to the top:
                    // its content scrolls. (On the roomier side it got half
                    // a laptop's editor at best, too little to read; shown
                    // whole, it pushed its lines out of view.) Never over
                    // the lines it is about. Decided when it opens or moves
                    // to other lines; when its content changes size it
                    // keeps its side unless it outgrew the room there.
                    // Scrolling never decides again.
                    // The most it may take below its lines with them still
                    // in view: all the viewport but them (whole pixels:
                    // their height is measured from scrolled positions).
                    let with_lines = (full - px(OVERLAY_GAP) - (bottom - top))
                        .max(full * OVERLAY_MIN_SHARE)
                        .max(px(OVERLAY_USABLE).min(full))
                        .max(px(OVERLAY_MIN_HEIGHT))
                        .min(full)
                        .round();
                    let below_or_above = |above: bool| Placement {
                        anchor: overlay.anchor,
                        height: measured,
                        above,
                        room: None,
                    };
                    let squeezed = Placement {
                        anchor: overlay.anchor,
                        height: measured,
                        above: false,
                        room: Some(with_lines),
                    };
                    let place = match kept {
                        Some(p) if !settled || (measured - p.height).abs() <= px(OVERLAY_SNAP) => p,
                        Some(p) if p.room.is_some() => Placement {
                            height: measured,
                            ..p
                        },
                        Some(p) if p.above && measured <= room_above => below_or_above(true),
                        None if measured <= room_below => below_or_above(false),
                        None if measured <= room_above => below_or_above(true),
                        // Below, the editor scrolling to show it and its
                        // lines; a view that can't shrink, whole if it fits
                        // the editor.
                        _ if measured <= with_lines => below_or_above(false),
                        _ if !overlay.shrinks && fits(measured) => below_or_above(false),
                        _ => squeezed,
                    };
                    // A window made smaller since it was placed.
                    let room = place.room.map(|room| room.min(full));
                    let shown = match room {
                        Some(room) => place.height.min(room),
                        None => shown_of(place.height),
                    };
                    max_height = room;
                    // The room below the text that the card needs, from the
                    // lines' distance to the end of the text (whole pixels:
                    // both move with the scroll), so scrolling never moves
                    // the range.
                    let text_end = state
                        .line_top(text.lines_len().saturating_sub(1))
                        .map_or(bottom, |t| dy + t + line_height);
                    let past =
                        (bottom - text_end).round() + px(OVERLAY_GAP + OVERLAY_MARGIN) + shown;
                    let viewport = state.text_bounds().map_or(height, |b| b.size.height);
                    let default_rows =
                        ((viewport * 0.5).max(line_height * 3.) / line_height).ceil() as usize;
                    let rows = (past.max(px(0.)) / line_height).ceil() as usize;
                    if rows > default_rows {
                        room_rows = Some(rows);
                    }
                    if settled && kept != Some(place) {
                        placement = Some(place);
                        if !place.above {
                            // Opened, moved or resized: show all of it.
                            let card_bottom = below + shown + px(OVERLAY_MARGIN);
                            let show = (card_bottom - height).max(px(0.));
                            reveal_by = Some(show.min((below - px(OVERLAY_MARGIN)).max(px(0.))));
                        }
                    }
                    if place.above {
                        let edge = top - px(OVERLAY_GAP);
                        (edge - shown, shown, Some((false, edge)))
                    } else {
                        (below, shown, Some((true, below)))
                    }
                }
                None => (px(OVERLAY_MARGIN), shown_of(measured), None),
            };
            // What the card's content may take: the viewport, or the room
            // it was squeezed into. Never changes as the editor scrolls.
            let max_height = max_height.or((!fits(measured)).then_some(full));
            self.overlays.room.set(max_height);
            let size = overlay.size.clone();
            let editor = cx.entity();
            elements.push(
                div()
                    .id("code-overlay")
                    .test_support()
                    .absolute()
                    .left(left)
                    .top(top)
                    .w(width)
                    .when_some(max_height, |d, max| d.max_h(max))
                    .occlude()
                    .overflow_y_scroll()
                    .child(
                        div().relative().child(overlay.view.clone()).child(
                            canvas(
                                move |bounds, _, cx| {
                                    let old = size.replace(Some(bounds.size));
                                    if old.is_some_and(|o| o != bounds.size) {
                                        editor.update(cx, |_, cx| cx.notify());
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                        ),
                    )
                    .into_any_element(),
            );
            // The caret points at the lines while they are on screen.
            if let Some((below, edge)) = caret
                && edge > px(0.)
                && edge < height
                && (if below {
                    edge <= top + px(1.)
                } else {
                    edge >= top + shown - px(1.)
                })
            {
                let p = &cx.tokens().palette;
                // The triangles fill a quarter to three quarters of the
                // icon's height; their base covers the overlay's border.
                let (glyph, y) = if below {
                    (Icon::CaretUp, edge + px(1. - CARET * 0.75))
                } else {
                    (Icon::CaretDown, edge - px(1. + CARET * 0.25))
                };
                elements.push(
                    div()
                        .absolute()
                        .left(left + px(CARET_LEFT))
                        .top(y)
                        .child(icon(glyph, px(CARET), p.surface.hsla()))
                        .into_any_element(),
                );
            }
        }
        self.set_room_below(room_rows, window, cx);
        if measuring {
            // Its size arrives with this frame: place it on the next.
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        if placement.is_some() {
            self.overlays.placement = placement;
        }
        if let Some(by) = reveal_by.filter(|by| *by > px(0.)) {
            self.state.update(cx, |state, cx| {
                state.set_scroll_y_f64(state.scroll_y_f64() - f64::from(f32::from(by)), cx);
            });
        }
        elements
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stacks_order_by_priority_then_as_set() {
        // 1 and 3 share line 4; 2 is alone; 4, 5 and 6 share line 9.
        let markers = [
            (1, 4, 10),
            (2, 0, 0),
            (3, 4, 40),
            (4, 9, 20),
            (5, 9, 20),
            (6, 9, 30),
        ];
        assert_eq!(stacks(&markers), vec![vec![2], vec![3, 1], vec![6, 4, 5]]);
        assert_eq!(face_of(&[3, 1], None), 0);
        assert_eq!(
            face_of(&[3, 1], Some(1)),
            1,
            "an open overlay's marker shows"
        );
        assert_eq!(face_of(&[3, 1], Some(9)), 0);
    }

    #[test]
    fn lines_of_ranges() {
        let text = Rope::from("one\ntwo\nthree\n");
        assert_eq!(lines_of(&text, &(0..4)), 0..1, "a whole line");
        assert_eq!(lines_of(&text, &(4..14)), 1..3, "two lines");
        assert_eq!(lines_of(&text, &(5..5)), 1..2, "empty: its line");
        assert_eq!(lines_of(&text, &(14..14)), 3..4, "the end");
    }
}
