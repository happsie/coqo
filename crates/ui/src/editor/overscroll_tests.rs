// SPDX-License-Identifier: Apache-2.0

//! A card anchored near the end of the file makes room instead of
//! scrolling inside itself (#524).

use gpui_kit::{Bounds, Pixels, px};

use super::markers::{OVERLAY_GAP, OVERLAY_MARGIN};
use super::tests::{Card, Harness, open};
use super::*;

const CARD: f32 = 520.;

fn file() -> String {
    (0..30).map(|i| format!("line {i}\n")).collect()
}

fn last_line_marker(text: &str) -> CodeMarker {
    let start = text.find("line 29").unwrap();
    CodeMarker {
        id: 9,
        range: start..text.len(),
        color: gpui_kit::red(),
        ..Default::default()
    }
}

/// How far the editor scrolls down at most, in pixels.
fn max_scroll(h: &mut Harness) -> f32 {
    h.with(|editor, _, cx| editor.scroll_by(px(-100_000.), cx));
    h.frame();
    scrolled(h)
}

fn scrolled(h: &Harness) -> f32 {
    h.cx.read(|cx| -(h.editor.read(cx).state.read(cx).scroll_y_f64() as f32))
}

fn card(h: &mut Harness, anchor: OverlayAnchor, height: f32) -> Bounds<Pixels> {
    let view = h.cx.update(|cx| cx.new(|_| Card(height)));
    h.with(move |editor, _, cx| editor.set_overlay(anchor, view.into(), cx));
    for _ in 0..4 {
        h.frame();
    }
    h.find("code-overlay").expect("the card is drawn")
}

fn frame_bottom(h: &Harness) -> Pixels {
    h.cx.read(|cx| {
        h.editor
            .read(cx)
            .overlays
            .frame()
            .expect("laid out")
            .bottom()
    })
}

#[test]
fn a_question_card_on_the_last_line_can_be_scrolled_fully_into_view() {
    let text = file();
    let mut h = open(&text);
    h.with(|editor, _, cx| editor.set_markers(vec![last_line_marker(&text)], cx));
    let before = max_scroll(&mut h);
    let shown = card(&mut h, OverlayAnchor::Marker(9), CARD);
    assert_eq!(shown.size.height, px(CARD), "no inner scroll: {shown:?}");
    let after = max_scroll(&mut h);
    assert!(after > before, "range grew: {before} -> {after}");
    let shown = h.find("code-overlay").unwrap();
    assert!(
        shown.bottom() <= frame_bottom(&h),
        "the whole card is in view: {shown:?}"
    );
    assert_eq!(shown.size.height, px(CARD));
}

#[test]
fn a_walkthrough_card_on_the_last_lines_can_be_scrolled_fully_into_view() {
    let mut h = open(&file());
    let before = max_scroll(&mut h);
    let anchor = OverlayAnchor::Lines { start: 28, end: 30 };
    let shown = card(&mut h, anchor, CARD);
    assert_eq!(shown.size.height, px(CARD), "no inner scroll: {shown:?}");
    // Opening it revealed it.
    assert!(shown.bottom() <= frame_bottom(&h), "{shown:?}");
    assert!(max_scroll(&mut h) > before);
    let shown = h.find("code-overlay").unwrap();
    assert!(shown.bottom() <= frame_bottom(&h), "{shown:?}");
}

#[test]
fn closing_the_card_restores_the_range_without_a_jump() {
    let mut h = open(&file());
    let before = max_scroll(&mut h);
    card(&mut h, OverlayAnchor::Lines { start: 28, end: 30 }, CARD);
    assert!(max_scroll(&mut h) > before);
    h.with(|editor, _, cx| editor.clear_overlay(cx));
    h.frame();
    h.frame();
    let top = scrolled(&h);
    assert!(
        top <= before + 1.,
        "clamped to the old range: {top} > {before}"
    );
    assert_eq!(max_scroll(&mut h), before);
}

#[test]
fn a_card_in_the_middle_changes_nothing() {
    let mut h = open(&file());
    let before = max_scroll(&mut h);
    h.with(|editor, _, cx| editor.scroll_by(px(100_000.), cx));
    h.frame();
    let at = scrolled(&h);
    card(&mut h, OverlayAnchor::Lines { start: 3, end: 4 }, 120.);
    assert_eq!(scrolled(&h), at, "not scrolled to reveal it");
    assert_eq!(max_scroll(&mut h), before);
}

#[test]
fn a_card_in_a_narrow_editor_stays_inside_it() {
    let text = format!("{}\nshort\n", "z".repeat(200));
    let mut h = super::tests::open_sized(&text, 300., 400.);
    let shown = card(&mut h, OverlayAnchor::Lines { start: 0, end: 1 }, 80.);
    let frame = h.cx.read(|cx| h.editor.read(cx).overlays.frame()).unwrap();
    assert!(
        shown.origin.x >= frame.origin.x && shown.right() <= frame.right(),
        "{shown:?} in {frame:?}"
    );
}

#[test]
fn a_card_taller_than_the_viewport_keeps_its_own_scroll() {
    let mut h = open(&file());
    let shown = card(&mut h, OverlayAnchor::Lines { start: 28, end: 30 }, 5000.);
    assert!(shown.size.height < px(5000.), "{shown:?}");
}

/// Where the card is at one scroll position.
#[derive(Debug, PartialEq)]
struct Seen {
    /// Below its lines (else above them).
    below: bool,
    /// The rows of room below the text.
    rows: Option<usize>,
    /// Its top and bottom in the editor.
    top: f32,
    bottom: f32,
}

fn seen(h: &mut Harness, lines: &Range<usize>) -> Seen {
    let shown = h.find("code-overlay").expect("the card is drawn");
    h.cx.read(|cx| {
        let editor = h.editor.read(cx);
        let frame = editor.overlays.frame().expect("laid out");
        let last = editor.line_top(lines.end - 1, cx).expect("laid out");
        let top = f32::from(shown.origin.y - frame.origin.y);
        Seen {
            below: top >= f32::from(last) + CODE_LINE_HEIGHT,
            rows: editor.overlays.extra_rows(),
            top,
            bottom: top + f32::from(shown.size.height),
        }
    })
}

/// Scroll by `step` px at a time (down for a negative step) until the
/// editor stops, checking at every step that the card stays on its side,
/// the range doesn't move and nothing moves without input. Whether the
/// whole card was in view at some step.
fn sweep(h: &mut Harness, lines: &Range<usize>, step: f32, first: &Seen) -> bool {
    let height = h.cx.read(|cx| {
        let frame = h.editor.read(cx).overlays.frame().expect("laid out");
        f32::from(frame.size.height)
    });
    let mut in_view = false;
    let mut at = scrolled(h);
    for i in 0..1000 {
        h.with(|editor, _, cx| editor.scroll_by(px(step), cx));
        h.frame();
        let now = seen(h, lines);
        let next = scrolled(h);
        h.frame();
        h.frame();
        assert_eq!(seen(h, lines), now, "step {i} by {step}: it settles");
        assert_eq!(scrolled(h), next, "step {i} by {step}: it settles");
        assert_eq!(
            now.below, first.below,
            "step {i} by {step}: flipped: {now:?}"
        );
        assert_eq!(now.rows, first.rows, "step {i} by {step}: the range moved");
        in_view |= now.top >= 0. && now.bottom <= height;
        // Only the user scrolls: by their step, or less at an end.
        let moved = at - next;
        assert!(
            (moved - step).abs() < 0.01 || (moved * step >= 0. && moved.abs() < step.abs()),
            "step {i}: scrolled by {moved}, not {step}"
        );
        if moved.abs() < 0.01 {
            return in_view;
        }
        at = next;
    }
    panic!("never reached the end");
}

/// Open a card of `height` on 0-based `lines`, with them at the bottom of
/// the editor, and scroll down and up through the end of the file.
fn scroll_through_the_end(lines: Range<usize>, height: f32) {
    let text = file();
    let mut h = open(&text);
    let start = text.find(&format!("line {}\n", lines.start)).unwrap();
    let end = text.find(&format!("line {}\n", lines.end - 1)).unwrap() + 1;
    let marker = CodeMarker {
        id: 9,
        range: start..end,
        color: gpui_kit::red(),
        ..Default::default()
    };
    h.with(|editor, _, cx| editor.set_markers(vec![marker], cx));
    h.frame();
    let bottom = h.cx.read(|cx| {
        let line = h.editor.read(cx).line_top(lines.end - 1, cx).unwrap();
        f32::from(line) + CODE_LINE_HEIGHT
    });
    h.with(move |editor, _, cx| editor.scroll_by(px(600. - 12. - bottom), cx));
    h.frame();
    card(&mut h, OverlayAnchor::Marker(9), height);
    let first = seen(&mut h, &lines);
    let mut in_view = false;
    for step in [-3., 2.5, -1.5, 3.] {
        in_view |= sweep(&mut h, &lines, step, &first);
    }
    assert!(
        in_view,
        "{lines:?}, {height} px: the whole card can be seen"
    );
}

#[test]
fn only_new_content_scrolls_to_show_the_card_again() {
    let mut h = open(&file());
    // Scrolled to the end: it fits neither side and hangs below the lines.
    max_scroll(&mut h);
    let view = h.cx.update(|cx| cx.new(|_| Card(CARD)));
    let card = view.clone();
    let anchor = OverlayAnchor::Lines { start: 28, end: 30 };
    h.with(move |editor, _, cx| editor.set_overlay(anchor, card.into(), cx));
    for _ in 0..4 {
        h.frame();
    }
    let resize = |h: &mut Harness, height: f32| {
        h.cx.update(|cx| {
            view.update(cx, |card, cx| {
                card.0 = height;
                cx.notify();
            })
        });
        for _ in 0..4 {
            h.frame();
        }
    };
    // The user scrolls up from the card: a pixel of layout snapping is not
    // new content and leaves the scroll where the user put it.
    h.with(|editor, _, cx| editor.scroll_by(px(200.), cx));
    h.frame();
    let at = scrolled(&h);
    resize(&mut h, CARD + 1.);
    assert_eq!(scrolled(&h), at, "a pixel doesn't scroll");
    // A reply streaming in does.
    resize(&mut h, CARD + 40.);
    let shown = h.find("code-overlay").unwrap();
    assert!(scrolled(&h) > at, "revealed again");
    assert!(shown.bottom() <= frame_bottom(&h), "{shown:?}");
}

#[test]
fn scrolling_past_a_card_on_the_last_line_never_flips_it() {
    scroll_through_the_end(29..30, CARD);
    scroll_through_the_end(29..30, 300.);
}

#[test]
fn scrolling_past_a_card_on_lines_25_to_28_never_flips_it() {
    scroll_through_the_end(24..28, CARD);
    scroll_through_the_end(24..28, 300.);
}

/// A laptop's editor, a step card taller than it on lines in its middle:
/// where the card is, its lines and the editor, in the editor.
fn tall_card_in_a_short_editor(height: f32) -> (Harness, Bounds<Pixels>, Pixels, Pixels) {
    let text: String = (0..100).map(|i| format!("line {i}\n")).collect();
    let mut h = super::tests::open_sized(&text, 800., 500.);
    h.frame();
    h.with(|editor, _, cx| editor.scroll_by(px(-(20. * CODE_LINE_HEIGHT - 200.)), cx));
    h.frame();
    let shown = card(&mut h, OverlayAnchor::Lines { start: 20, end: 22 }, height);
    let (top, bottom) = h.cx.read(|cx| {
        let editor = h.editor.read(cx);
        let frame = editor.overlays.frame().expect("laid out");
        let line = |l| frame.origin.y + editor.line_top(l, cx).expect("laid out");
        (line(20), line(22))
    });
    (h, shown, top, bottom)
}

#[test]
fn a_card_taller_than_the_editor_takes_all_of_it_under_its_lines() {
    let (h, shown, top, bottom) = tall_card_in_a_short_editor(900.);
    let frame = h.cx.read(|cx| h.editor.read(cx).overlays.frame()).unwrap();
    assert!(
        top >= frame.top(),
        "its lines stay in view: {top:?} {frame:?}"
    );
    assert!(
        shown.top() >= bottom,
        "under its lines: {shown:?} {bottom:?}"
    );
    assert!(
        shown.bottom() <= frame.bottom(),
        "all of it in view: {shown:?}"
    );
    // The editor, but for its two lines, the gap and the margins: not the
    // half beside the lines that was left where they were.
    let rest = frame.size.height - px(2. * OVERLAY_MARGIN + OVERLAY_GAP + 2. * CODE_LINE_HEIGHT);
    assert!(
        shown.size.height >= rest - px(1.),
        "{shown:?}: {rest:?} of room"
    );
    let room = h.cx.read(|cx| h.editor.read(cx).overlay_room());
    assert_eq!(room, Some(shown.size.height), "the view is told its height");
}

#[test]
fn a_card_that_fits_is_not_told_a_height() {
    let (h, shown, ..) = tall_card_in_a_short_editor(300.);
    assert_eq!(shown.size.height, px(300.));
    let room = h.cx.read(|cx| h.editor.read(cx).overlay_room());
    assert_eq!(room, None, "it shows all its content");
}

#[test]
fn a_card_growing_taller_than_the_editor_moves_under_its_lines() {
    let text: String = (0..100).map(|i| format!("line {i}\n")).collect();
    let mut h = super::tests::open_sized(&text, 800., 500.);
    h.frame();
    // Its lines near the bottom: the card fits above them.
    h.with(|editor, _, cx| editor.scroll_by(px(-(20. * CODE_LINE_HEIGHT - 400.)), cx));
    h.frame();
    let view = h.cx.update(|cx| cx.new(|_| Card(300.)));
    let anchor = OverlayAnchor::Lines { start: 20, end: 22 };
    let card = view.clone();
    h.with(move |editor, _, cx| editor.set_overlay(anchor, card.into(), cx));
    for _ in 0..4 {
        h.frame();
    }
    let line = |h: &mut Harness, l| {
        h.cx.read(|cx| {
            let editor = h.editor.read(cx);
            editor.overlays.frame().unwrap().origin.y + editor.line_top(l, cx).unwrap()
        })
    };
    let shown = h.find("code-overlay").unwrap();
    assert!(shown.bottom() <= line(&mut h, 20), "above: {shown:?}");
    // The question field opens, or a reply streams in.
    h.cx.update(|cx| {
        view.update(cx, |card, cx| {
            card.0 = 900.;
            cx.notify();
        })
    });
    for _ in 0..4 {
        h.frame();
    }
    let shown = h.find("code-overlay").unwrap();
    let frame = h.cx.read(|cx| h.editor.read(cx).overlays.frame()).unwrap();
    let (top, bottom) = (line(&mut h, 20), line(&mut h, 22));
    assert!(top >= frame.top(), "its lines in view: {top:?}");
    assert!(shown.top() >= bottom, "under them: {shown:?}");
    assert!(shown.bottom() <= frame.bottom(), "in view: {shown:?}");
    assert!(shown.size.height >= px(380.), "{shown:?}");
}

/// Too tall to show whole with its two lines, but not taller than the
/// editor: a view that shrinks is squeezed under its lines, any other is
/// shown whole.
#[test]
fn only_a_shrinking_card_is_squeezed_to_keep_its_lines_in_view() {
    for shrinks in [true, false] {
        let text: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let mut h = super::tests::open_sized(&text, 800., 500.);
        h.frame();
        h.with(|editor, _, cx| editor.scroll_by(px(-(20. * CODE_LINE_HEIGHT - 200.)), cx));
        h.frame();
        let view = h.cx.update(|cx| cx.new(|_| Card(450.)));
        let anchor = OverlayAnchor::Lines { start: 20, end: 22 };
        h.with(move |editor, _, cx| {
            if shrinks {
                editor.set_shrinking_overlay(anchor, view.into(), cx)
            } else {
                editor.set_overlay(anchor, view.into(), cx)
            }
        });
        for _ in 0..4 {
            h.frame();
        }
        let shown = h.find("code-overlay").unwrap();
        let (frame, top) = h.cx.read(|cx| {
            let editor = h.editor.read(cx);
            let frame = editor.overlays.frame().unwrap();
            (frame, editor.line_top(20, cx).map(|t| frame.origin.y + t))
        });
        assert!(shown.bottom() <= frame.bottom(), "{shrinks}: {shown:?}");
        if shrinks {
            assert!(top.is_some_and(|t| t >= frame.top()), "{shrinks}: {top:?}");
            assert!(shown.size.height < px(450.), "{shown:?}");
        } else {
            assert_eq!(shown.size.height, px(450.));
        }
    }
}
