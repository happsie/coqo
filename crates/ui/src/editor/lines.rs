// SPDX-License-Identifier: Apache-2.0

//! A diff shown as text (#610): labels in place of line numbers, tints
//! behind whole lines, and styles over ranges of the text.
//!
//! The skeleton review shows a file in a read-only [`CodeEditor`]: its
//! lines (context, or removed and added in a diff) and the skeleton's steps
//! as lines of their own. Those lines are not the file's, so the editor's numbers would
//! be wrong:
//!
//! - **Labels** ([`CodeEditor::set_line_labels`]): one per line, drawn
//!   where the numbers are (right-aligned, `text_subtle`) in place of
//!   them, such as the old and new numbers of a diff line, or nothing on a
//!   step. The gutter is as wide as the longest label.
//! - **Tints** ([`CodeEditor::set_line_tints`]): a band across the whole
//!   row, gutter included, behind lines (an added line's green).
//! - **Styles** ([`CodeEditor::set_text_styles`]): highlight styles over
//!   byte ranges, as the syntax highlighter's would be (the owner
//!   highlights each side of a diff on its own, so a removed line is
//!   highlighted as the old file had it).

use std::{ops::Range, rc::Rc};

use gpui_kit::component::RopeExt as _;
use gpui_kit::component::input::TextDecoration;
use gpui_kit::{
    AnyElement, Context, HighlightStyle, Hsla, IntoElement as _, ParentElement as _, Pixels,
    SharedString, Styled as _, Window, div, px,
};

use super::{CODE_LINE_HEIGHT, CodeEditor, GUTTER_GAP};
use crate::theme::ActiveTokens as _;

/// A JetBrains Mono character at the code's 13 px.
const LABEL_CHAR: f32 = 7.8;
/// Space between a label and the marker glyphs before the code.
const LABEL_PAD: f32 = 8.;

/// The labels, tints and styles of one editor.
#[derive(Default)]
pub(super) struct Lines {
    labels: Option<Rc<Vec<SharedString>>>,
    tints: Vec<(Range<usize>, Hsla)>,
    styles: Vec<(Range<usize>, HighlightStyle)>,
    decorations: Option<gpui_kit::component::input::TextDecorationCollection>,
}

impl Lines {
    /// The width the labels take, if there are any.
    pub(super) fn label_width(&self) -> Option<Pixels> {
        let labels = self.labels.as_ref()?;
        let chars = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
        Some(px(chars as f32 * LABEL_CHAR + LABEL_PAD))
    }
}

impl CodeEditor {
    /// Show `labels` (one per line, from the first) where the line numbers
    /// are, in place of them; `None` brings the numbers back.
    pub fn set_line_labels(
        &mut self,
        labels: Option<Vec<SharedString>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.lines.labels.as_deref() == labels.as_ref() {
            return;
        }
        let numbers = labels.is_none();
        self.lines.labels = labels.map(Rc::new);
        self.state
            .update(cx, |state, cx| state.set_line_number(numbers, window, cx));
        cx.notify();
    }

    /// The labels, as set.
    pub fn line_labels(&self) -> Option<&[SharedString]> {
        self.lines.labels.as_deref().map(Vec::as_slice)
    }

    /// Tint whole lines (0-based, `end` exclusive), replacing the tints set
    /// before.
    pub fn set_line_tints(&mut self, tints: Vec<(Range<usize>, Hsla)>, cx: &mut Context<Self>) {
        if self.lines.tints != tints {
            self.lines.tints = tints;
            cx.notify();
        }
    }

    /// The tints, as set.
    pub fn line_tints(&self) -> &[(Range<usize>, Hsla)] {
        &self.lines.tints
    }

    /// Style byte ranges of the text, replacing the styles set before. They
    /// follow edits as decorations do.
    pub fn set_text_styles(
        &mut self,
        styles: Vec<(Range<usize>, HighlightStyle)>,
        cx: &mut Context<Self>,
    ) {
        if self.lines.styles == styles {
            return;
        }
        let decorations: Vec<TextDecoration> = styles
            .iter()
            .map(|(range, style)| TextDecoration::new(range.clone(), *style))
            .collect();
        match &self.lines.decorations {
            Some(collection) => collection.set(decorations, cx),
            None => {
                let collection = self.state.update(cx, |state, cx| {
                    state.create_decorations_collection(decorations, cx)
                });
                self.lines.decorations = Some(collection);
            }
        }
        self.lines.styles = styles;
        cx.notify();
    }

    /// Replace the whole text, as one remote edit of what differs (so the
    /// scroll position, markers and the overlay stay where they are).
    pub fn replace_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.text(cx);
        if old == text {
            return;
        }
        let prefix = old
            .char_indices()
            .zip(text.chars())
            .find(|((_, a), b)| a != b)
            .map_or(old.len().min(text.len()), |((i, _), _)| i);
        let (old_rest, new_rest) = (&old[prefix..], &text[prefix..]);
        let suffix = old_rest
            .chars()
            .rev()
            .zip(new_rest.chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum::<usize>()
            .min(old_rest.len())
            .min(new_rest.len());
        let range = prefix..old.len() - suffix;
        let insert = text[prefix..text.len() - suffix].to_owned();
        self.apply_remote_edits(&[(range, insert)], window, cx);
    }

    /// The tints and labels, drawn over the editor (under the markers).
    pub(super) fn render_lines(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        if self.lines.tints.is_empty() && self.lines.labels.is_none() {
            return Vec::new();
        }
        let state = self.state.read(cx);
        let (Some(frame), Some(text), Some(gutter)) = (
            self.overlays.frame(),
            state.text_bounds(),
            state.gutter_width(),
        ) else {
            return Vec::new();
        };
        let Some(visible) = self.visible_lines(cx) else {
            return Vec::new();
        };
        let line_height = px(CODE_LINE_HEIGHT);
        let dx = text.origin.x - frame.origin.x;
        let dy = text.origin.y - frame.origin.y;
        let height = frame.size.height;
        let count = state.text().lines_len();
        let visible = visible.start..visible.end.min(count);
        let mut out = Vec::new();
        for (range, color) in &self.lines.tints {
            let (start, end) = (range.start.max(visible.start), range.end.min(visible.end));
            if start >= end {
                continue;
            }
            let (Some(top), Some(last)) = (state.line_top(start), state.line_top(end - 1)) else {
                continue;
            };
            let (top, bottom) = (dy + top, dy + last + line_height);
            if bottom < px(0.) || top > height {
                continue;
            }
            out.push(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(top)
                    .h(bottom - top)
                    .bg(*color)
                    .into_any_element(),
            );
        }
        if let (Some(labels), Some(width)) = (&self.lines.labels, self.lines.label_width()) {
            let p = &cx.tokens().palette;
            let right = dx + gutter - px(GUTTER_GAP);
            let font = cx.tokens().metrics.font_mono.clone();
            for line in visible {
                let Some(label) = labels.get(line).filter(|l| !l.is_empty()) else {
                    continue;
                };
                let Some(top) = state.line_top(line).map(|t| dy + t) else {
                    continue;
                };
                if top + line_height < px(0.) || top > height {
                    continue;
                }
                out.push(
                    div()
                        .absolute()
                        .left(right - width)
                        .w(width - px(LABEL_PAD))
                        .top(top)
                        .h(line_height)
                        .flex()
                        .items_center()
                        .justify_end()
                        .whitespace_nowrap()
                        .font_family(font.clone())
                        .text_size(px(super::CODE_TEXT_SIZE))
                        .text_color(p.text_subtle.hsla())
                        .child(label.clone())
                        .into_any_element(),
                );
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::open;
    use super::*;

    #[test]
    fn labels_replace_the_numbers_and_widen_the_gutter() {
        let mut h = open("one\ntwo\nthree\n");
        let before = h.cx.read(|cx| {
            h.editor
                .read(cx)
                .state
                .read(cx)
                .gutter_width()
                .expect("laid out")
        });
        h.with(|editor, window, cx| {
            editor.set_line_labels(
                Some(vec!["10 12".into(), "".into(), "   13".into()]),
                window,
                cx,
            )
        });
        h.frame();
        let after = h.cx.read(|cx| {
            let editor = h.editor.read(cx);
            assert_eq!(editor.line_labels().map(<[_]>::len), Some(3));
            editor.state.read(cx).gutter_width().expect("laid out")
        });
        assert!(after > before, "{after:?} > {before:?}");
    }

    #[test]
    fn replacing_the_text_edits_only_what_differs() {
        let mut h = open("alpha\nbeta\ngamma\n");
        h.with(|editor, window, cx| editor.replace_text("alpha\nBETA!\ngamma\n", window, cx));
        assert_eq!(h.text(), "alpha\nBETA!\ngamma\n");
        h.with(|editor, window, cx| editor.replace_text("", window, cx));
        assert_eq!(h.text(), "");
    }

    #[test]
    fn tints_and_styles_are_kept_as_set() {
        let mut h = open("one\ntwo\n");
        let green = gpui_kit::hsla(0.33, 0.5, 0.5, 0.11);
        h.with(|editor, _, cx| {
            editor.set_line_tints(vec![(1..2, green)], cx);
            editor.set_text_styles(
                vec![(
                    0..3,
                    HighlightStyle {
                        color: Some(green),
                        ..Default::default()
                    },
                )],
                cx,
            );
        });
        h.cx.read(|cx| {
            assert_eq!(h.editor.read(cx).line_tints(), &[(1..2, green)]);
        });
    }
}
