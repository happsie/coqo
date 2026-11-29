//! A visual row whose offsets remain in source UTF-8 bytes.
use gpui::{
    App, Bounds, Hsla, Pixels, Point, ShapedLine, SharedString, TextAlign, Window, fill, point, px,
    size,
};
use std::ops::Range;

/// Coqo patch (PATCHES.md, #133): virtual text laid out in a row, at a gap
/// before the glyph at `ix`.
pub(crate) struct Inlay {
    /// The row's byte offset it sits at.
    pub(crate) ix: usize,
    /// Whether the caret at `ix` goes after it (it leads the text after).
    pub(crate) leads: bool,
    /// The gap's start in the row, and its width.
    pub(crate) x: Pixels,
    pub(crate) width: Pixels,
    /// Where its pill starts within the gap (after its margin), the pill's
    /// width, and the text's offset within the pill.
    pub(crate) pill_x: Pixels,
    pub(crate) pill_width: Pixels,
    pub(crate) text_x: Pixels,
    pub(crate) background: Option<(Hsla, Pixels)>,
    pub(crate) text: ShapedLine,
}

pub(crate) struct InlineFragment {
    pub(crate) range: Range<usize>,
    pub(crate) x: Pixels,
    pub(crate) width: Pixels,
    pub(crate) text: Option<ShapedLine>,
}

pub(crate) struct InputLine {
    pub(crate) len: usize,
    pub(crate) width: Pixels,
    pub(crate) text: SharedString,
    content: Content,
}
// A shaped row is boxed: `ShapedLine` keeps its decoration runs inline, kilobytes
// per row, and a long wrapped line lays out tens of thousands of unshaped rows
// that would otherwise each be that large. Only shaped rows near the viewport
// pay the allocation.
enum Content {
    Text(Box<ShapedLine>),
    Inline(Vec<InlineFragment>),
    // Coqo patch (PATCHES.md, #133): `base` is the row as shaped, for the
    // caret and hit testing; `shifted` has its glyphs moved past the
    // inlays' gaps, for painting.
    Inlays {
        base: Box<ShapedLine>,
        shifted: Box<ShapedLine>,
        inlays: Vec<Inlay>,
    },
}
impl From<ShapedLine> for InputLine {
    fn from(line: ShapedLine) -> Self {
        Self {
            len: line.len,
            width: line.width,
            text: line.text.clone(),
            content: Content::Text(Box::new(line)),
        }
    }
}
impl InputLine {
    pub(crate) fn inline(text: SharedString, fragments: Vec<InlineFragment>) -> Self {
        let width = fragments.last().map_or(px(0.), |f| f.x + f.width);
        Self {
            len: text.len(),
            text,
            width,
            content: Content::Inline(fragments),
        }
    }
    /// Coqo patch (PATCHES.md, #133): `line` with `inlays` (by `ix`, those
    /// that lead the text after first) laid out in it. Each inlay's `x`
    /// is set here.
    pub(crate) fn with_inlays(line: ShapedLine, mut inlays: Vec<Inlay>) -> Self {
        if inlays.is_empty() {
            return Self::from(line);
        }
        let mut shift = px(0.);
        for inlay in &mut inlays {
            inlay.x = line.x_for_index(inlay.ix) + shift;
            shift += inlay.width;
        }
        let shift_at = |index: usize| -> Pixels {
            inlays
                .iter()
                .take_while(|i| i.ix <= index)
                .map(|i| i.width)
                .sum()
        };
        let layout = gpui::LineLayout {
            font_size: line.font_size,
            width: line.width + shift,
            ascent: line.ascent,
            descent: line.descent,
            runs: line
                .runs
                .iter()
                .map(|run| gpui::ShapedRun {
                    font_id: run.font_id,
                    glyphs: run
                        .glyphs
                        .iter()
                        .map(|glyph| gpui::ShapedGlyph {
                            position: point(glyph.position.x + shift_at(glyph.index), glyph.position.y),
                            ..glyph.clone()
                        })
                        .collect(),
                })
                .collect(),
            len: line.len,
        };
        let mut shifted = line.clone();
        *shifted = std::sync::Arc::new(layout);
        Self {
            len: line.len,
            width: line.width + shift,
            text: line.text.clone(),
            content: Content::Inlays {
                base: Box::new(line),
                shifted: Box::new(shifted),
                inlays,
            },
        }
    }

    /// The width of the gaps a caret or glyph at `ix` is past: every inlay
    /// before `ix`, and at `ix` those that lead the text after it (laid out
    /// first), or all of them for a glyph (`glyph`).
    fn gaps_before(inlays: &[Inlay], ix: usize, glyph: bool) -> Pixels {
        inlays
            .iter()
            .take_while(|i| i.ix < ix || (i.ix == ix && (glyph || i.leads)))
            .map(|i| i.width)
            .sum()
    }

    /// The row's offset for `x` with inlays: an inlay's own offset when `x`
    /// is in its gap, else the base row's at `x` less the gaps before it.
    fn inlay_hit(inlays: &[Inlay], x: Pixels) -> Result<usize, Pixels> {
        let mut before = px(0.);
        for i in inlays {
            if x < i.x {
                break;
            }
            if x < i.x + i.width {
                return Ok(i.ix);
            }
            before += i.width;
        }
        Err(x - before)
    }

    /// A row away from the viewport, keeping its length without being shaped.
    ///
    /// It has no glyphs and no width: it is never painted where it can be seen, and only its
    /// length is needed to place the rows after it.
    pub(crate) fn unshaped(len: usize) -> Self {
        Self {
            len,
            width: px(0.),
            text: SharedString::default(),
            content: Content::Inline(Vec::new()),
        }
    }
    pub(crate) fn x_for_index(&self, ix: usize) -> Pixels {
        match &self.content {
            Content::Text(line) => line.x_for_index(ix),
            Content::Inlays { base, inlays, .. } => {
                base.x_for_index(ix) + Self::gaps_before(inlays, ix, false)
            }
            Content::Inline(fragments) => {
                for f in fragments {
                    if ix < f.range.end {
                        return f.x
                            + f.text.as_ref().map_or(
                                if ix <= f.range.start { px(0.) } else { f.width },
                                |line| line.x_for_index(ix.saturating_sub(f.range.start)),
                            );
                    }
                }
                self.width
            }
        }
    }
    pub(crate) fn closest_index_for_x(&self, x: Pixels) -> usize {
        match &self.content {
            Content::Text(line) => line.closest_index_for_x(x),
            Content::Inlays { base, inlays, .. } => match Self::inlay_hit(inlays, x) {
                Ok(ix) => ix,
                Err(x) => base.closest_index_for_x(x),
            },
            Content::Inline(fragments) => {
                for f in fragments {
                    if x <= f.x + f.width {
                        return f.text.as_ref().map_or(
                            if x - f.x < f.width / 2. {
                                f.range.start
                            } else {
                                f.range.end
                            },
                            |line| f.range.start + line.closest_index_for_x(x - f.x),
                        );
                    }
                }
                self.len
            }
        }
    }
    pub(crate) fn index_for_x(&self, x: Pixels) -> Option<usize> {
        match &self.content {
            Content::Text(line) => line.index_for_x(x),
            Content::Inlays { base, inlays, .. } => match Self::inlay_hit(inlays, x) {
                Ok(ix) => Some(ix),
                Err(x) => base.index_for_x(x),
            },
            Content::Inline(_) => {
                (x >= px(0.) && x <= self.width).then(|| self.closest_index_for_x(x))
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint(
        &self,
        pos: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.paint_pass(pos, height, align, width, false, window, cx);
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_background(
        &self,
        pos: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.paint_pass(pos, height, align, width, true, window, cx);
    }
    #[allow(clippy::too_many_arguments)]
    fn paint_pass(
        &self,
        pos: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        width: Option<Pixels>,
        background: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let paint = |line: &ShapedLine, pos, align, width, window: &mut Window, cx: &mut App| {
            if background {
                let _ = line.paint_background(pos, height, align, width, window, cx);
            } else {
                let _ = line.paint(pos, height, align, width, window, cx);
            }
        };
        match &self.content {
            Content::Text(line) => paint(line, pos, align, width, window, cx),
            Content::Inlays {
                shifted, inlays, ..
            } => {
                paint(shifted, pos, align, width, window, cx);
                // Inlays are laid out from the left; a code editor's rows are.
                for inlay in inlays {
                    let x = pos.x + inlay.x + inlay.pill_x;
                    if background {
                        if let Some((color, radius)) = inlay.background {
                            // The pill hugs the text, centred in the row.
                            let h = (inlay.text.ascent + inlay.text.descent + px(4.)).min(height);
                            let top = pos.y + (height - h) / 2.;
                            window.paint_quad(
                                fill(
                                    Bounds::new(point(x, top), size(inlay.pill_width, h)),
                                    color,
                                )
                                .corner_radii(radius),
                            );
                        }
                    } else {
                        let _ = inlay.text.paint(
                            point(x + inlay.text_x, pos.y),
                            height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
            }
            Content::Inline(fragments) => {
                let remaining = (width.unwrap_or(self.width) - self.width).max(px(0.));
                let offset = match align {
                    TextAlign::Right => remaining,
                    TextAlign::Center => remaining / 2.,
                    _ => px(0.),
                };
                for f in fragments {
                    if let Some(line) = &f.text {
                        paint(
                            line,
                            pos + point(offset + f.x, px(0.)),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
            }
        }
    }
}
