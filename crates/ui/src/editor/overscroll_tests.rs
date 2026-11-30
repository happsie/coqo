// SPDX-License-Identifier: Apache-2.0

//! A card anchored near the end of the file makes room instead of
//! scrolling inside itself (#524).

use gpui_kit::{Bounds, Pixels, px};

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
