// SPDX-License-Identifier: Apache-2.0

//! Inline virtual text (#133), headless: it takes room in the line, the
//! caret skips it, and it follows edits.

use std::ops::Range;

use super::tests::{Harness, open};
use super::*;

const TEXT: &str = "let x = 1;\nlet y = 2;\n";

fn at(needle: &str) -> usize {
    TEXT.find(needle).unwrap()
}

fn left(h: &mut Harness, range: Range<usize>) -> f32 {
    let b =
        h.cx.read(|cx| h.editor.read(cx).bounds_of(range, cx))
            .expect("laid out");
    f32::from(b.origin.x)
}

fn hint(h: &mut Harness, texts: Vec<InlineText>) {
    h.with(|editor, _, cx| editor.set_inline_texts("lsp", texts, cx));
}

fn selections(h: &mut Harness) -> Vec<Range<usize>> {
    h.cx.read(|cx| h.editor.read(cx).selections(cx))
}

#[test]
fn an_inline_text_moves_the_code_after_it_aside_but_not_the_caret() {
    let mut h = open(TEXT);
    let after_x = at("x") + 1;
    let eq = at("=");
    let before = left(&mut h, eq..eq + 1);
    let caret_before = left(&mut h, after_x..after_x);
    hint(
        &mut h,
        vec![InlineText::new(after_x, ": Int", InlineKind::Hint)],
    );
    let moved = left(&mut h, eq..eq + 1) - before;
    assert!(moved > 20., "the code after it moved by {moved}");
    // The caret at its offset is still right after `x`, before it.
    assert_eq!(left(&mut h, after_x..after_x), caret_before);
    // The line below is untouched.
    let y = at("y");
    let row2 = left(&mut h, y..y + 1);
    hint(&mut h, Vec::new());
    assert_eq!(left(&mut h, y..y + 1), row2);
    assert_eq!(left(&mut h, eq..eq + 1), before);
}

#[test]
fn the_caret_steps_over_an_inline_text() {
    let mut h = open(TEXT);
    let after_x = at("x") + 1;
    hint(
        &mut h,
        vec![
            InlineText::new(after_x, ": Int", InlineKind::Hint),
            InlineText::new(at("2"), "value:", InlineKind::Hint).leading(),
        ],
    );
    h.with(|editor, _, cx| editor.set_selections(&[after_x - 1..after_x - 1], cx));
    h.press("right");
    assert_eq!(selections(&mut h), [after_x..after_x]);
    h.press("right");
    assert_eq!(selections(&mut h), [after_x + 1..after_x + 1], "one step");
    h.press("left");
    h.press("left");
    assert_eq!(selections(&mut h), [after_x - 1..after_x - 1]);
    // A leading text: the caret at its offset is after it, next to `2`.
    let two = at("2");
    let caret = left(&mut h, two..two);
    let glyph = left(&mut h, two..two + 1);
    assert_eq!(caret, glyph);
    // A click on a text puts the caret at its offset.
    let b =
        h.cx.read(|cx| h.editor.read(cx).bounds_of(at("=")..at("=") + 1, cx))
            .unwrap();
    let x = b.origin.x - gpui_kit::px(12.);
    let y = b.center().y;
    let mut vcx = gpui_kit::VisualTestContext::from_window(h.window, &h.cx);
    vcx.simulate_click(gpui_kit::point(x, y), gpui_kit::Modifiers::none());
    h.frame();
    assert_eq!(selections(&mut h), [after_x..after_x]);
}

#[test]
fn inline_texts_follow_edits() {
    let mut h = open(TEXT);
    let after_x = at("x") + 1;
    hint(
        &mut h,
        vec![
            InlineText::new(after_x, ": Int", InlineKind::Hint),
            InlineText::new(at("2"), "value:", InlineKind::Hint).leading(),
        ],
    );
    // Someone adds a line above.
    h.remote(&[(0..0, "// a\n")]);
    let offsets = |h: &mut Harness| -> Vec<usize> {
        h.cx.read(|cx| h.editor.read(cx).inline_texts(cx))
            .into_iter()
            .map(|(o, _)| o)
            .collect()
    };
    assert_eq!(offsets(&mut h), [after_x + 5, at("2") + 5]);
    // Typing at a following text's offset goes before it; at a leading
    // text's, after it.
    h.with(|editor, _, cx| editor.set_selections(&[after_x + 5..after_x + 5], cx));
    h.type_text("yz");
    assert_eq!(offsets(&mut h), [after_x + 7, at("2") + 7]);
    let two = at("2") + 7;
    h.with(|editor, _, cx| editor.set_selections(&[two..two], cx));
    h.type_text("1");
    assert_eq!(offsets(&mut h), [after_x + 7, two]);
    assert_eq!(&h.text()[two..two + 2], "12");
    // Deleting the line with one drops it.
    h.remote(&[(0..at("\n") + 7, "")]);
    assert_eq!(offsets(&mut h).len(), 1);
}
