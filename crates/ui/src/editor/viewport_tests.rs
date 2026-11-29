// SPDX-License-Identifier: Apache-2.0

//! The viewport stays on the same text when others edit above it (#152).

// `&[a..b]` is a list of one selection here.
#![allow(clippy::single_range_in_vec_init)]

use super::tests::{Harness, open};
use super::*;

fn long_text() -> String {
    (0..400).map(|i| format!("line {i}\n")).collect()
}

/// Scrolled to the middle: the first visible line's text, and its top.
fn scrolled(h: &mut Harness) -> (String, f32) {
    h.with(|editor, _, cx| editor.scroll_by(px(-2400.), cx));
    h.frame();
    top(h)
}

fn top(h: &mut Harness) -> (String, f32) {
    h.cx.read(|cx| {
        let editor = h.editor.read(cx);
        let first = editor.visible_lines(cx).expect("laid out").start;
        let text = editor.text(cx);
        let line = text.lines().nth(first).unwrap_or_default().to_owned();
        (line, f32::from(editor.line_top(first, cx).expect("top")))
    })
}

#[test]
fn a_remote_insert_above_keeps_the_same_top_line() {
    let mut h = open(&long_text());
    let before = scrolled(&mut h);
    assert!(!before.0.is_empty() && before.0 != "line 0", "{before:?}");
    let insert = "added\n".repeat(20);
    h.remote(&[(0..0, insert.as_str())]);
    h.frame();
    assert_eq!(top(&mut h), before);
}

#[test]
fn a_remote_delete_above_keeps_the_same_top_line() {
    let mut h = open(&long_text());
    let before = scrolled(&mut h);
    // Twenty lines of "line N\n" from the top.
    let end = h.text().match_indices('\n').nth(19).unwrap().0 + 1;
    h.remote(&[(0..end, "")]);
    h.frame();
    assert_eq!(top(&mut h), before);
}

#[test]
fn an_edit_below_the_viewport_changes_nothing() {
    let mut h = open(&long_text());
    let before = scrolled(&mut h);
    let end = h.text().len();
    h.remote(&[(end..end, "tail\n")]);
    h.frame();
    assert_eq!(top(&mut h), before);
}

#[test]
fn a_local_edit_scrolls_as_before() {
    let mut h = open(&long_text());
    let before = scrolled(&mut h);
    let start = h.text().find("line 0\n").unwrap();
    h.with(|editor, _, cx| editor.set_selections(&[start..start], cx));
    h.type_text("x");
    h.frame();
    // The caret was at the top: typing there scrolls back to it, as it always did.
    assert_ne!(top(&mut h).0, before.0);
}

#[test]
fn offsets_map_through_edits() {
    let edits = vec![(0..0, "abc".to_owned()), (10..12, "x".to_owned())];
    assert_eq!(
        map_offset(0, &edits),
        3,
        "an insert at the offset pushes it"
    );
    assert_eq!(map_offset(5, &edits), 8);
    assert_eq!(
        map_offset(11, &edits),
        13,
        "inside replaced text: its start"
    );
    assert_eq!(map_offset(20, &edits), 20 + 3 - 1);
}
