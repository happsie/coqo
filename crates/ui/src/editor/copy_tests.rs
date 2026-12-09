// SPDX-License-Identifier: Apache-2.0

//! Copy on select (#1148) in a headless editor: a settled mouse or keyboard
//! selection reaches the clipboard while the switch is on, and only then.

// `&[a..b]` is a list of one selection here.
#![allow(clippy::single_range_in_vec_init)]

use gpui_kit::{ClipboardItem, Modifiers, MouseButton, VisualTestContext};

use super::tests::{Harness, open};
use super::*;
use crate::copy_on_select;

const TEXT: &str = "alpha beta gamma\nsecond line\n";

fn harness(on: bool) -> Harness {
    let mut h = open(TEXT);
    h.cx.update(|cx| {
        copy_on_select::set_enabled(on, cx);
        cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    });
    h.with(|editor, _, cx| editor.set_selections(&[0..0], cx));
    h
}

fn clipboard(h: &Harness) -> Option<String> {
    h.cx.read(copy_on_select::clipboard_text)
}

fn origin_of(h: &Harness, range: Range<usize>) -> gpui_kit::Point<gpui_kit::Pixels> {
    h.cx.read(|cx| h.editor.read(cx).bounds_of(range, cx))
        .expect("on screen")
        .origin
}

/// Drag from the start of "alpha" to the start of "beta".
fn drag_over_a_word(h: &mut Harness) {
    let start = origin_of(h, 0..1);
    let end = origin_of(h, 6..7);
    let mut vcx = VisualTestContext::from_window(h.window, &h.cx);
    vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    h.frame();
}

#[test]
fn a_mouse_selection_is_copied_when_it_settles() {
    let mut h = harness(true);
    drag_over_a_word(&mut h);
    let selected = h.cx.read(|cx| h.editor.read(cx).selections(cx));
    assert!(!selected[0].is_empty(), "the drag selected something");
    let text = h.text();
    assert_eq!(clipboard(&h), Some(text[selected[0].clone()].to_owned()));
}

#[test]
fn a_keyboard_selection_is_copied() {
    let mut h = harness(true);
    h.press("shift-right");
    h.press("shift-right");
    assert_eq!(clipboard(&h).as_deref(), Some("al"));
}

#[test]
fn nothing_is_copied_when_it_is_off() {
    let mut h = harness(false);
    drag_over_a_word(&mut h);
    h.press("shift-right");
    assert_eq!(clipboard(&h).as_deref(), Some("before"));
}

#[test]
fn an_empty_selection_leaves_the_clipboard_alone() {
    let mut h = harness(true);
    // A click, and a move of the cursor, select nothing.
    let at = origin_of(&h, 6..7);
    let mut vcx = VisualTestContext::from_window(h.window, &h.cx);
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    h.frame();
    h.press("right");
    assert_eq!(clipboard(&h).as_deref(), Some("before"));
}

#[test]
fn programmatic_selections_are_not_copied() {
    let mut h = harness(true);
    h.with(|editor, _, cx| editor.set_selections(&[0..5], cx));
    assert_eq!(clipboard(&h).as_deref(), Some("before"));
}
