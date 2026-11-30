// SPDX-License-Identifier: Apache-2.0

//! How a span's characters reach the screen (#527). Font text runs drift off
//! the cell grid as soon as one glyph comes from a fallback font with another
//! advance, and fonts draw box drawing and Powerline shapes with gaps at a
//! tall line height. So the view splits every span into [`Piece`]s:
//!
//! - ordinary characters stay a text run in the terminal font;
//! - box drawing, block elements and Powerline separators are *drawn* as
//!   cell-exact shapes ([`box_rects`], [`Powerline`]);
//! - private-use icons (Nerd Font) are one glyph per cell in the bundled
//!   symbols font;
//! - anything else outside the terminal font's coverage (CJK, emoji) is one
//!   glyph per cell (two for wide ones), so its fallback advance cannot shift
//!   the characters after it.

use coqo_protocol::methods::terminal::{Span, cell_groups};

/// A part of a span, positioned relative to the span's first column.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    /// Characters the terminal font draws itself, one cell each.
    Text { col: u16, text: String },
    /// One cell group in the symbols font.
    Symbol { col: u16, text: String },
    /// One cell group from whichever font has it, `cells` wide.
    Glyph { col: u16, text: String, cells: u16 },
    /// A character the view paints as shapes.
    Drawn { col: u16, ch: char },
}

/// What kind of drawing a character gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    Drawn,
    Symbol,
    Other,
}

/// Block elements, box drawing (except the diagonals) and the Powerline
/// separators the view can paint.
pub fn is_drawn(c: char) -> bool {
    matches!(c, '\u{2500}'..='\u{2570}' | '\u{2574}'..='\u{259F}') || Powerline::of(c).is_some()
}

fn kind(c: char) -> Kind {
    if is_drawn(c) {
        Kind::Drawn
    } else if matches!(
        c,
        '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{2700}'..='\u{27BF}'
    ) || matches!(
        c,
        '\u{23FB}'..='\u{23FE}' | '\u{2B58}' | '\u{2665}' | '\u{26A1}'
    ) {
        Kind::Symbol
    } else if c.is_ascii() || is_in_terminal_font(c) {
        Kind::Text
    } else {
        Kind::Other
    }
}

/// Scripts JetBrains Mono covers with its own monospaced advance.
fn is_in_terminal_font(c: char) -> bool {
    matches!(
        c,
        '\u{00A0}'..='\u{024F}'
            | '\u{0370}'..='\u{03FF}'
            | '\u{0400}'..='\u{04FF}'
            | '\u{1E00}'..='\u{1EFF}'
            | '\u{2010}'..='\u{2027}'
            | '\u{2030}'..='\u{205E}'
            | '\u{2190}'..='\u{21FF}'
            | '\u{2200}'..='\u{22FF}'
            | '\u{25A0}'..='\u{25FF}'
    )
}

/// Split a span into pieces. A narrow span of plain text is one `Text` piece.
pub fn plan(span: &Span) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let step: u16 = if span.wide { 2 } else { 1 };
    // The text run being built: its first column and text.
    let mut run: Option<(u16, String)> = None;
    let mut col = 0u16;
    for group in cell_groups(&span.text) {
        let c = group.chars().next().unwrap_or(' ');
        let piece = match kind(c) {
            Kind::Text if !span.wide => {
                run.get_or_insert_with(|| (col, String::new()))
                    .1
                    .push_str(group);
                col += step;
                continue;
            }
            Kind::Drawn => Piece::Drawn { col, ch: c },
            Kind::Symbol => Piece::Symbol {
                col,
                text: group.to_owned(),
            },
            Kind::Text | Kind::Other => Piece::Glyph {
                col,
                text: group.to_owned(),
                cells: step,
            },
        };
        if let Some((col, text)) = run.take() {
            pieces.push(Piece::Text { col, text });
        }
        pieces.push(piece);
        col += step;
    }
    if let Some((col, text)) = run {
        pieces.push(Piece::Text { col, text });
    }
    pieces
}

/// A rectangle in pixels, relative to the cell's top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
}

/// What to paint for a block element or box drawing character: rectangles in
/// the foreground colour at `alpha`.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub rects: Vec<Rect>,
    pub alpha: f32,
}

/// Line styles of the four arms of a box drawing character.
const NONE: u8 = 0;
const LIGHT: u8 = 1;
const HEAVY: u8 = 2;
const DOUBLE: u8 = 3;

/// `up right down left` styles (0 none, 1 light, 2 heavy, 3 double) of
/// U+2500..=U+257F, four digits each. Dashed lines are drawn solid.
const BOX: &str = "01010202101020200101020210102020010102021010202001100210012002200011001200210022110012002100220010011002200120021110121021101120212022101220222010111012201110212021201210222022011101120211021201210122022102221101110212011202210121022201220211111112121112122111112121212112221111221221221212222122222122220101020210102020030330300310013003300013003100331300310033001003300130031310313033301013303130330313013103331303310133031313313133330110001110011100000000000000000110000100001000022000020000200201102001022010";

/// The arms of a box drawing character `[up, right, down, left]`.
fn box_arms(c: char) -> Option<[u8; 4]> {
    let i = (c as u32).checked_sub(0x2500).filter(|i| *i < 128)? as usize;
    let d = BOX.as_bytes().get(i * 4..i * 4 + 4)?;
    let arms = [d[0] - b'0', d[1] - b'0', d[2] - b'0', d[3] - b'0'];
    (arms != [NONE; 4]).then_some(arms)
}

/// The strokes of an arm as (start, end, side) across the centre line: one
/// line, or two for a double arm (side -1 before the centre, 1 after).
fn strokes(style: u8, lt: f32) -> Vec<(f32, f32, i8)> {
    match style {
        NONE => Vec::new(),
        DOUBLE => vec![(-1.5 * lt, -0.5 * lt, -1), (0.5 * lt, 1.5 * lt, 1)],
        HEAVY => vec![(-lt, lt, 0)],
        _ => vec![(-lt / 2., lt / 2., 0)],
    }
}

/// Thickness of box drawing's light lines for a line height.
pub fn light_thickness(lh: f32) -> f32 {
    (lh / 16.).round().max(1.)
}

/// The rectangles of a box drawing character in a `cw` x `lh` cell: arms
/// run to the cell's edges (so neighbours join) and meet in the centre.
pub fn box_rects(c: char, cw: f32, lh: f32) -> Option<Vec<Rect>> {
    let [up, right, down, left] = box_arms(c)?;
    let lt = light_thickness(lh);
    let thickness = |s: u8| match s {
        LIGHT => lt,
        HEAVY => lt * 2.,
        DOUBLE => lt * 3.,
        _ => 0.,
    };
    let (mx, my) = (cw / 2., lh / 2.);
    let hh = thickness(left).max(thickness(right)) / 2.;
    let hv = thickness(up).max(thickness(down)) / 2.;
    let mut out = Vec::new();
    // Horizontal arms, towards the right edge or the left one.
    for (style, positive) in [(right, true), (left, false)] {
        for (lo, hi, side) in strokes(style, lt) {
            let perp = match side {
                -1 => up,
                1 => down,
                _ => NONE,
            };
            let inner = style == DOUBLE && perp == DOUBLE;
            if positive {
                let x = if inner { mx + lt / 2. } else { mx - hv };
                out.push(Rect::new(x, my + lo, cw - x, hi - lo));
            } else {
                let end = if inner { mx - lt / 2. } else { mx + hv };
                out.push(Rect::new(0., my + lo, end, hi - lo));
            }
        }
    }
    // Vertical arms, towards the bottom edge or the top one.
    for (style, positive) in [(down, true), (up, false)] {
        for (lo, hi, side) in strokes(style, lt) {
            let perp = match side {
                -1 => left,
                1 => right,
                _ => NONE,
            };
            let inner = style == DOUBLE && perp == DOUBLE;
            if positive {
                let y = if inner { my + lt / 2. } else { my - hh };
                out.push(Rect::new(mx + lo, y, hi - lo, lh - y));
            } else {
                let end = if inner { my - lt / 2. } else { my + hh };
                out.push(Rect::new(mx + lo, 0., hi - lo, end));
            }
        }
    }
    out.retain(|r| r.w > 0. && r.h > 0.);
    Some(out)
}

/// The rectangles of a block element (U+2580..=U+259F) and their opacity.
pub fn block_shape(c: char, cw: f32, lh: f32) -> Option<Shape> {
    let (w, h) = (cw, lh);
    let q = |x: f32, y: f32| Rect::new(x * w / 2., y * h / 2., w / 2., h / 2.);
    let full = || vec![Rect::new(0., 0., w, h)];
    let (rects, alpha) = match c {
        '\u{2580}' => (vec![Rect::new(0., 0., w, h / 2.)], 1.),
        '\u{2581}'..='\u{2588}' => {
            let n = (c as u32 - 0x2580) as f32;
            (vec![Rect::new(0., h * (1. - n / 8.), w, h * n / 8.)], 1.)
        }
        '\u{2589}'..='\u{258F}' => {
            let n = (0x2590 - c as u32) as f32;
            (vec![Rect::new(0., 0., w * n / 8., h)], 1.)
        }
        '\u{2590}' => (vec![Rect::new(w / 2., 0., w / 2., h)], 1.),
        '\u{2591}' => (full(), 0.25),
        '\u{2592}' => (full(), 0.5),
        '\u{2593}' => (full(), 0.75),
        '\u{2594}' => (vec![Rect::new(0., 0., w, h / 8.)], 1.),
        '\u{2595}' => (vec![Rect::new(w * 7. / 8., 0., w / 8., h)], 1.),
        '\u{2596}' => (vec![q(0., 1.)], 1.),
        '\u{2597}' => (vec![q(1., 1.)], 1.),
        '\u{2598}' => (vec![q(0., 0.)], 1.),
        '\u{2599}' => (vec![q(0., 0.), q(0., 1.), q(1., 1.)], 1.),
        '\u{259A}' => (vec![q(0., 0.), q(1., 1.)], 1.),
        '\u{259B}' => (vec![q(0., 0.), q(1., 0.), q(0., 1.)], 1.),
        '\u{259C}' => (vec![q(0., 0.), q(1., 0.), q(1., 1.)], 1.),
        '\u{259D}' => (vec![q(1., 0.)], 1.),
        '\u{259E}' => (vec![q(1., 0.), q(0., 1.)], 1.),
        '\u{259F}' => (vec![q(1., 0.), q(0., 1.), q(1., 1.)], 1.),
        _ => return None,
    };
    Some(Shape { rects, alpha })
}

/// The shape of any drawn box drawing or block character.
pub fn shape(c: char, cw: f32, lh: f32) -> Option<Shape> {
    box_rects(c, cw, lh)
        .map(|rects| Shape { rects, alpha: 1. })
        .or_else(|| block_shape(c, cw, lh))
}

/// Powerline separators (U+E0B0..=U+E0B7), drawn to fill the cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Powerline {
    /// Solid triangle, pointing right or left.
    Triangle { right: bool },
    /// The thin outline of a triangle.
    Chevron { right: bool },
    /// Solid half circle.
    Round { right: bool },
    /// The thin outline of a half circle.
    RoundOutline { right: bool },
}

impl Powerline {
    pub fn of(c: char) -> Option<Self> {
        Some(match c {
            '\u{E0B0}' => Self::Triangle { right: true },
            '\u{E0B1}' => Self::Chevron { right: true },
            '\u{E0B2}' => Self::Triangle { right: false },
            '\u{E0B3}' => Self::Chevron { right: false },
            '\u{E0B4}' => Self::Round { right: true },
            '\u{E0B5}' => Self::RoundOutline { right: true },
            '\u{E0B6}' => Self::Round { right: false },
            '\u{E0B7}' => Self::RoundOutline { right: false },
            _ => return None,
        })
    }

    /// The outline in cell pixels and whether to fill it (else stroke it).
    pub fn points(self, cw: f32, lh: f32) -> (Vec<(f32, f32)>, bool) {
        let flip = |right: bool, x: f32| if right { x } else { cw - x };
        match self {
            Self::Triangle { right } | Self::Chevron { right } => (
                vec![
                    (flip(right, 0.), 0.),
                    (flip(right, cw), lh / 2.),
                    (flip(right, 0.), lh),
                ],
                matches!(self, Self::Triangle { .. }),
            ),
            Self::Round { right } | Self::RoundOutline { right } => {
                const STEPS: usize = 16;
                let pts = (0..=STEPS)
                    .map(|i| {
                        let t = -std::f32::consts::FRAC_PI_2
                            + std::f32::consts::PI * i as f32 / STEPS as f32;
                        (flip(right, cw * t.cos().max(0.)), lh / 2. * (1. + t.sin()))
                    })
                    .collect();
                (pts, matches!(self, Self::Round { .. }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coqo_protocol::methods::terminal::Style;

    fn span(col: u16, text: &str, wide: bool) -> Span {
        Span {
            col,
            text: text.into(),
            wide,
            style: Style::default(),
        }
    }

    #[test]
    fn box_table_is_complete() {
        assert_eq!(BOX.len(), 128 * 4);
        assert_eq!(box_arms('\u{2500}'), Some([0, 1, 0, 1]));
        assert_eq!(box_arms('\u{2554}'), Some([0, 3, 3, 0]));
        assert_eq!(box_arms('\u{254B}'), Some([2, 2, 2, 2]));
        assert_eq!(box_arms('\u{2570}'), Some([1, 1, 0, 0]));
        assert_eq!(box_arms('\u{257F}'), Some([2, 0, 1, 0]));
        assert_eq!(box_arms('\u{2571}'), None);
    }

    #[test]
    fn box_drawing_fills_cells_edge_to_edge() {
        let (cw, lh) = (8.4, 20.);
        let h = box_rects('\u{2500}', cw, lh).unwrap();
        let (left, right) = (
            h.iter().map(|r| r.x).fold(f32::MAX, f32::min),
            h.iter().map(|r| r.x + r.w).fold(0., f32::max),
        );
        assert_eq!((left, right), (0., cw), "{h:?}");
        assert!(h.iter().all(|r| r.h == 1.), "one line, no stubs: {h:?}");
        let v = box_rects('\u{2502}', cw, lh).unwrap();
        let (top, bottom) = (
            v.iter().map(|r| r.y).fold(f32::MAX, f32::min),
            v.iter().map(|r| r.y + r.h).fold(0., f32::max),
        );
        assert_eq!((top, bottom), (0., lh), "{v:?}");
        assert!(v.iter().all(|r| r.w == 1.), "{v:?}");
        // A corner reaches the right and bottom edges only.
        let c = box_rects('\u{250C}', cw, lh).unwrap();
        assert!(c.iter().any(|r| r.x + r.w == cw));
        assert!(c.iter().any(|r| r.y + r.h == lh));
        assert!(c.iter().all(|r| r.x > 0. && r.y > 0.));
    }

    #[test]
    fn every_shape_stays_inside_its_cell() {
        let (cw, lh) = (8.4, 20.);
        for c in ('\u{2500}'..='\u{259F}').filter(|c| is_drawn(*c)) {
            let s = shape(c, cw, lh).unwrap_or_else(|| panic!("no shape for {c:?}"));
            assert!(!s.rects.is_empty(), "{c:?}");
            for r in s.rects {
                assert!(r.x >= 0. && r.y >= 0., "{c:?} {r:?}");
                assert!(
                    r.x + r.w <= cw + 1e-3 && r.y + r.h <= lh + 1e-3,
                    "{c:?} {r:?}"
                );
            }
        }
    }

    #[test]
    fn double_corner_keeps_both_lines() {
        let rects = box_rects('\u{2554}', 8., 20.).unwrap();
        // Two strokes right, two down.
        assert_eq!(rects.len(), 4);
    }

    #[test]
    fn full_block_and_halves() {
        let full = block_shape('\u{2588}', 8., 20.).unwrap();
        assert_eq!(full.rects, vec![Rect::new(0., 0., 8., 20.)]);
        let lower = block_shape('\u{2584}', 8., 20.).unwrap();
        assert_eq!(lower.rects, vec![Rect::new(0., 10., 8., 10.)]);
        let left = block_shape('\u{258C}', 8., 20.).unwrap();
        assert_eq!(left.rects, vec![Rect::new(0., 0., 4., 20.)]);
        assert_eq!(block_shape('\u{2592}', 8., 20.).unwrap().alpha, 0.5);
    }

    #[test]
    fn powerline_triangle_spans_the_cell_height() {
        let (pts, filled) = Powerline::of('\u{E0B0}').unwrap().points(8., 20.);
        assert!(filled);
        assert_eq!(pts, vec![(0., 0.), (8., 10.), (0., 20.)]);
        let (pts, _) = Powerline::of('\u{E0B2}').unwrap().points(8., 20.);
        assert_eq!(pts, vec![(8., 0.), (0., 10.), (8., 20.)]);
        let (round, _) = Powerline::of('\u{E0B4}').unwrap().points(8., 20.);
        assert!(
            round
                .iter()
                .all(|(x, y)| (0. ..=8.01).contains(x) && (0. ..=20.01).contains(y))
        );
    }

    #[test]
    fn plain_text_stays_one_run() {
        let pieces = plan(&span(3, "git status é", false));
        assert_eq!(
            pieces,
            vec![Piece::Text {
                col: 0,
                text: "git status é".into()
            }]
        );
    }

    #[test]
    fn powerline_segment_splits_into_text_and_drawn() {
        let pieces = plan(&span(0, " main \u{E0B0}", false));
        assert_eq!(
            pieces,
            vec![
                Piece::Text {
                    col: 0,
                    text: " main ".into()
                },
                Piece::Drawn {
                    col: 6,
                    ch: '\u{E0B0}'
                },
            ]
        );
    }

    #[test]
    fn nerd_font_icons_take_their_own_cell() {
        let pieces = plan(&span(0, "a\u{F115}b", false));
        assert_eq!(
            pieces,
            vec![
                Piece::Text {
                    col: 0,
                    text: "a".into()
                },
                Piece::Symbol {
                    col: 1,
                    text: "\u{F115}".into()
                },
                Piece::Text {
                    col: 2,
                    text: "b".into()
                },
            ]
        );
    }

    #[test]
    fn wide_characters_take_two_cells() {
        let pieces = plan(&span(4, "\u{4E2D}", true));
        assert_eq!(
            pieces,
            vec![Piece::Glyph {
                col: 0,
                text: "\u{4E2D}".into(),
                cells: 2
            }]
        );
    }

    #[test]
    fn combining_marks_share_their_base_cell() {
        let pieces = plan(&span(0, "e\u{0301}x", false));
        assert_eq!(
            pieces,
            vec![Piece::Text {
                col: 0,
                text: "e\u{0301}x".into()
            }]
        );
    }
}
