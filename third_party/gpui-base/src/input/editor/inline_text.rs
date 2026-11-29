//! Coqo patch (PATCHES.md, issue #133): inline virtual text.
//!
//! Text the editor shows between characters that is not part of the
//! document: inlay hints (`: i32` after `let x`), ghost values from a live
//! trace (`units = 150` at a line's end). It takes part in the line's layout,
//! so the code after it moves aside, and the caret and hit testing skip it:
//! the caret is never inside one, and a click on one lands at its offset.
//! Offsets follow edits like decorations do.
use std::{collections::BTreeMap, ops::Range};

use gpui::{Context, Hsla, Pixels, SharedString};

use super::{EditorMode, InputBaseState};

/// Which text an inline text belongs to, and so which side of it the caret
/// sits on at its offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InlineTextSide {
    /// It leads the text after its offset (a parameter name before an
    /// argument): the caret at the offset is after it, and what is typed
    /// there goes after it. Laid out before the offset's `After` ones.
    Before,
    /// It follows the text before its offset (a type hint after `x`): the
    /// caret at the offset is before it, and what is typed there goes
    /// before it (it moves with the text before).
    #[default]
    After,
}

/// How an inline text looks. The editor's font, at `font_size` if set.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InlineTextStyle {
    /// Its text colour; the editor's muted foreground when `None`.
    pub color: Option<Hsla>,
    /// A pill behind it.
    pub background: Option<Hsla>,
    /// Italic.
    pub italic: bool,
    /// Its font size; the editor's when `None`.
    pub font_size: Option<Pixels>,
    /// Space before it (before its pill).
    pub margin_left: Pixels,
    /// Space between the pill's edge and the text, each side.
    pub padding: Pixels,
    /// The pill's corner radius.
    pub corner_radius: Pixels,
}

/// Virtual text at a UTF-8 byte offset of the document.
#[derive(Clone, Debug, PartialEq)]
pub struct InlineText {
    offset: usize,
    text: SharedString,
    side: InlineTextSide,
    style: InlineTextStyle,
}

impl InlineText {
    /// `text` at `offset`, after the text before it, in the default style.
    pub fn new(offset: usize, text: impl Into<SharedString>) -> Self {
        Self {
            offset,
            text: text.into(),
            side: InlineTextSide::default(),
            style: InlineTextStyle::default(),
        }
    }

    /// Belonging to the text before or after its offset.
    pub fn with_side(mut self, side: InlineTextSide) -> Self {
        self.side = side;
        self
    }

    /// In `style`.
    pub fn with_style(mut self, style: InlineTextStyle) -> Self {
        self.style = style;
        self
    }

    /// Its offset, moved by edits since it was set.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Its text.
    pub fn text(&self) -> &SharedString {
        &self.text
    }

    /// Its side.
    pub fn side(&self) -> InlineTextSide {
        self.side
    }

    /// Its style.
    pub fn style(&self) -> &InlineTextStyle {
        &self.style
    }

    /// The width it takes on the line, its text being `text_width` wide.
    pub(crate) fn width(&self, text_width: Pixels) -> Pixels {
        self.style.margin_left + self.style.padding * 2. + text_width
    }
}

/// The editor's inline texts, by owner, and all of them sorted by offset
/// (each offset's [`InlineTextSide::Before`] ones first) for layout.
#[derive(Default)]
pub(crate) struct InlineTexts {
    groups: BTreeMap<SharedString, Vec<InlineText>>,
    sorted: Vec<InlineText>,
}

impl InlineTexts {
    fn rebuild(&mut self) {
        self.sorted = self.groups.values().flatten().cloned().collect();
        self.sorted.sort_by_key(|t| (t.offset, t.side));
    }

    /// Replace `group`'s; whether anything changed.
    fn set(&mut self, group: SharedString, texts: Vec<InlineText>) -> bool {
        let changed = if texts.is_empty() {
            self.groups.remove(&group).is_some()
        } else if self.groups.get(&group) == Some(&texts) {
            false
        } else {
            self.groups.insert(group, texts);
            true
        };
        if changed {
            self.rebuild();
        }
        changed
    }

    pub(crate) fn clear(&mut self) {
        self.groups.clear();
        self.sorted.clear();
    }

    /// Those at offsets in `range`, its end included, in layout order.
    pub(crate) fn within(&self, range: Range<usize>) -> &[InlineText] {
        let start = self.sorted.partition_point(|t| t.offset < range.start);
        let end = self.sorted.partition_point(|t| t.offset <= range.end);
        &self.sorted[start..end.max(start)]
    }

    pub(crate) fn all(&self) -> &[InlineText] {
        &self.sorted
    }

    /// Follow the replacement of `edited` by `inserted_len` bytes. One whose
    /// offset was inside the replaced text is dropped.
    pub(crate) fn adjust_for_edit(&mut self, edited: &Range<usize>, inserted_len: usize) {
        if self.sorted.last().is_none_or(|t| t.offset < edited.start) {
            return;
        }
        for texts in self.groups.values_mut() {
            texts.retain_mut(|t| match adjust(t.offset, t.side, edited, inserted_len) {
                Some(offset) => {
                    t.offset = offset;
                    true
                }
                None => false,
            });
        }
        self.groups.retain(|_, texts| !texts.is_empty());
        self.rebuild();
    }
}

/// Where an inline text at `offset` goes when `edited` is replaced by
/// `inserted_len` bytes; `None` when its place was replaced.
fn adjust(
    offset: usize,
    side: InlineTextSide,
    edited: &Range<usize>,
    inserted_len: usize,
) -> Option<usize> {
    let shifted = |o: usize| (o + inserted_len).saturating_sub(edited.len());
    if offset < edited.start {
        return Some(offset);
    }
    if offset == edited.start {
        // The caret there is after a leading text and before a following
        // one: what is typed goes there.
        return Some(match side {
            InlineTextSide::Before => offset,
            InlineTextSide::After => edited.start + inserted_len,
        });
    }
    if offset < edited.end {
        return None;
    }
    Some(shifted(offset))
}

impl InputBaseState<EditorMode> {
    /// Replace `group`'s inline texts (an empty list removes them). Offsets
    /// are clipped to the document and to character boundaries.
    pub fn set_inline_texts(
        &mut self,
        group: impl Into<SharedString>,
        texts: Vec<InlineText>,
        cx: &mut Context<Self>,
    ) {
        use super::RopeExt as _;
        let len = self.text.len();
        let texts = texts
            .into_iter()
            .filter(|t| t.offset <= len && !t.text.is_empty())
            .map(|mut t| {
                t.offset = self.text.clip_offset(t.offset, sum_tree::Bias::Left);
                t
            })
            .collect();
        if self.extras.inline_texts.set(group.into(), texts) {
            cx.notify();
        }
    }

    /// Every inline text, in layout order, at its current offset.
    pub fn inline_texts(&self) -> &[InlineText] {
        self.extras.inline_texts.all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(list: &[(usize, InlineTextSide)]) -> InlineTexts {
        let mut t = InlineTexts::default();
        t.set(
            "g".into(),
            list.iter()
                .map(|&(o, s)| InlineText::new(o, "x").with_side(s))
                .collect(),
        );
        t
    }

    fn offsets(t: &InlineTexts) -> Vec<usize> {
        t.all().iter().map(InlineText::offset).collect()
    }

    #[test]
    fn typing_at_an_offset_keeps_leading_texts_and_moves_following_ones() {
        use InlineTextSide::*;
        let mut t = texts(&[(4, After), (4, Before), (10, After)]);
        t.adjust_for_edit(&(4..4), 2);
        assert_eq!(offsets(&t), [4, 6, 12]);
        assert_eq!(t.all()[0].side(), Before);
        assert_eq!(t.all()[1].side(), After);
    }

    #[test]
    fn a_deletion_drops_texts_inside_it_and_shifts_those_after() {
        use InlineTextSide::*;
        let mut t = texts(&[(2, After), (5, After), (8, Before), (12, After)]);
        t.adjust_for_edit(&(3..8), 0);
        assert_eq!(offsets(&t), [2, 3, 7]);
    }

    #[test]
    fn within_includes_the_end_and_orders_before_first() {
        use InlineTextSide::*;
        let t = texts(&[(5, After), (5, Before), (9, After), (1, After)]);
        let found: Vec<_> = t.within(5..9).iter().map(|t| (t.offset(), t.side())).collect();
        assert_eq!(found, [(5, Before), (5, After), (9, After)]);
        assert!(t.within(6..8).is_empty());
    }
}
