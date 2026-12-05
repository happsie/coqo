// SPDX-License-Identifier: Apache-2.0

//! How a span's characters reach the screen (#527). Font text runs drift off
//! the cell grid as soon as one glyph comes from a fallback font with another
//! advance, and fonts draw box drawing and Powerline shapes with gaps at a
//! tall line height. So the view splits every span into [`Piece`]s:
//!
//! - characters the terminal font draws one cell wide stay a text run in it;
//! - box drawing, block elements and Powerline separators are *drawn* as
//!   cell-exact shapes ([`box_rects`], [`Powerline`]);
//! - icons the bundled symbols font has (Nerd Font private-use code points,
//!   and the few symbols it carries elsewhere) are one glyph per cell in it;
//! - anything else (CJK, emoji, arrows the terminal font lacks) is one glyph
//!   per cell (two for wide ones) from whichever font has it, so its fallback
//!   advance cannot shift the characters after it.
//!
//! Which font has what is asked of a [`Coverage`], so a `terminal.font_family`
//! the user picked is routed by its real glyphs, not by a table.

use coqo_protocol::methods::terminal::{Span, cell_groups};

/// A part of a span, positioned relative to the span's first column.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    /// Characters the terminal font draws itself, one cell each.
    Text { col: u16, text: String },
    /// One cell group in the symbols font, `cells` wide: an icon followed by
    /// a blank cell takes that cell too, as a Nerd Font icon does in the
    /// terminals prompts are made in.
    Symbol { col: u16, text: String, cells: u16 },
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

/// Which characters the terminal's fonts have.
pub trait Coverage {
    /// The terminal font has `c`, one cell wide.
    fn in_terminal_font(&self, c: char) -> bool;
    /// The bundled symbols font has `c`.
    fn in_symbols_font(&self, c: char) -> bool;
}

/// Block elements, box drawing (except the diagonals) and the Powerline
/// separators the view can paint.
pub fn is_drawn(c: char) -> bool {
    matches!(c, '\u{2500}'..='\u{2570}' | '\u{2574}'..='\u{259F}') || Powerline::of(c).is_some()
}

/// Unicode's private-use areas, where Nerd Font icons live.
fn is_private_use(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}')
}

fn kind(c: char, fonts: &dyn Coverage) -> Kind {
    if is_drawn(c) {
        Kind::Drawn
    } else if c.is_ascii() {
        Kind::Text
    } else if is_private_use(c) {
        // Nerd Font icons come from the symbols font even when the terminal
        // font is a patched Nerd Font: its icons are often wider than a cell.
        if fonts.in_symbols_font(c) {
            Kind::Symbol
        } else {
            Kind::Other
        }
    } else if fonts.in_terminal_font(c) {
        Kind::Text
    } else if fonts.in_symbols_font(c) {
        Kind::Symbol
    } else {
        Kind::Other
    }
}

/// Split a span into pieces. A narrow span of plain text is one `Text` piece.
pub fn plan(span: &Span, fonts: &dyn Coverage) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let step: u16 = if span.wide { 2 } else { 1 };
    // The text run being built: its first column and text.
    let mut run: Option<(u16, String)> = None;
    let mut col = 0u16;
    let mut groups = cell_groups(&span.text).peekable();
    while let Some(group) = groups.next() {
        let c = group.chars().next().unwrap_or(' ');
        let piece = match kind(c, fonts) {
            Kind::Text if !span.wide => {
                run.get_or_insert_with(|| (col, String::new()))
                    .1
                    .push_str(group);
                col += step;
                continue;
            }
            Kind::Drawn => Piece::Drawn { col, ch: c },
            Kind::Symbol => {
                let cells = if span.wide {
                    step
                } else if groups.next_if_eq(&" ").is_some() {
                    2
                } else {
                    1
                };
                let piece = Piece::Symbol {
                    col,
                    text: group.to_owned(),
                    cells,
                };
                if let Some((col, text)) = run.take() {
                    pieces.push(Piece::Text { col, text });
                }
                pieces.push(piece);
                col += cells;
                continue;
            }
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

    /// Fonts like the bundled ones: a terminal font with Latin and some
    /// arrows, a symbols font with Nerd Font icons and the power symbol.
    struct Fonts;

    impl Coverage for Fonts {
        fn in_terminal_font(&self, c: char) -> bool {
            matches!(c, '\u{00A0}'..='\u{024F}' | '\u{2190}'..='\u{2193}')
        }
        fn in_symbols_font(&self, c: char) -> bool {
            matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0001}'..='\u{F1AF0}' | '\u{23FB}' | '\u{26A1}')
        }
    }

    fn plan(span: &Span) -> Vec<Piece> {
        super::plan(span, &Fonts)
    }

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
                    text: "\u{F115}".into(),
                    cells: 1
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

    /// starship's git status arrows and marks: not in the terminal font, so
    /// each gets its own cell instead of shifting the text after it.
    #[test]
    fn characters_no_bundled_font_has_take_their_own_cell() {
        let pieces = plan(&span(0, "\u{21E1}1\u{2718}", false));
        assert_eq!(
            pieces,
            vec![
                Piece::Glyph {
                    col: 0,
                    text: "\u{21E1}".into(),
                    cells: 1
                },
                Piece::Text {
                    col: 1,
                    text: "1".into()
                },
                Piece::Glyph {
                    col: 2,
                    text: "\u{2718}".into(),
                    cells: 1
                },
            ]
        );
    }

    #[test]
    fn terminal_font_characters_stay_in_the_run() {
        let pieces = plan(&span(0, "\u{2191}2 \u{00E9}", false));
        assert_eq!(
            pieces,
            vec![Piece::Text {
                col: 0,
                text: "\u{2191}2 \u{00E9}".into()
            }]
        );
    }

    /// Material Design icons sit in the supplementary private-use plane;
    /// symbols outside the private-use areas still come from the symbols font.
    #[test]
    fn wide_symbol_glyphs_advance_two_cells() {
        let pieces = plan(&span(0, "\u{26A1}\u{26A1}", true));
        let cols: Vec<u16> = pieces
            .iter()
            .map(|p| match p {
                Piece::Symbol { col, .. } | Piece::Glyph { col, .. } => *col,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(cols, vec![0, 2]);
    }

    #[test]
    fn symbols_font_icons_anywhere_use_it() {
        let pieces = plan(&span(0, "\u{F08DB}\u{23FB}", false));
        assert_eq!(
            pieces,
            vec![
                Piece::Symbol {
                    col: 0,
                    text: "\u{F08DB}".into(),
                    cells: 1
                },
                Piece::Symbol {
                    col: 1,
                    text: "\u{23FB}".into(),
                    cells: 1
                },
            ]
        );
    }

    /// A private-use character the symbols font lacks (a font's own icons)
    /// falls back to whichever font has it, in its own cell.
    #[test]
    fn unknown_private_use_falls_back_per_cell() {
        let pieces = plan(&span(0, "\u{F0000}", false));
        assert_eq!(
            pieces,
            vec![Piece::Glyph {
                col: 0,
                text: "\u{F0000}".into(),
                cells: 1
            }]
        );
    }

    /// A prompt puts a space after each icon; the icon takes that cell too,
    /// so it can be drawn at the size it has in the user's own terminal.
    #[test]
    fn an_icon_before_a_space_takes_two_cells() {
        let pieces = plan(&span(0, "\u{F418} main \u{E7A8}", false));
        assert_eq!(
            pieces,
            vec![
                Piece::Symbol {
                    col: 0,
                    text: "\u{F418}".into(),
                    cells: 2
                },
                Piece::Text {
                    col: 2,
                    text: "main ".into()
                },
                Piece::Symbol {
                    col: 7,
                    text: "\u{E7A8}".into(),
                    cells: 1
                },
            ]
        );
    }
}
