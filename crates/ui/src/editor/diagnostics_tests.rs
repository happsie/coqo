// SPDX-License-Identifier: Apache-2.0

//! Squiggles, gutter marks and the hover card (#498), headless.

// `&[a..b]` is a list of one selection here.
#![allow(clippy::single_range_in_vec_init)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;

use super::tests::{Harness, open};
use super::*;

const TEXT: &str = "fn main() {\n    let alpha = 1;\n    let beta = undefined;\n}\n";

fn span(text: &str, needle: &str) -> Range<usize> {
    let start = text.find(needle).unwrap();
    start..start + needle.len()
}

fn error(range: Range<usize>) -> Diagnostic {
    Diagnostic {
        range,
        severity: Severity::Error,
        message: "cannot find value `undefined`".into(),
        source: Some("rustc".into()),
        code: Some("E0425".into()),
    }
}

fn set(h: &mut Harness, group: &str, d: Vec<Diagnostic>) {
    h.with(|editor, _, cx| editor.set_diagnostics(group, d, cx));
}

fn squiggles(h: &mut Harness) -> Vec<Range<usize>> {
    h.cx.read(|cx| h.editor.read(cx).squiggles(cx))
}

#[test]
fn a_diagnostic_is_a_squiggle_with_a_gutter_mark() {
    let mut h = open(TEXT);
    let undefined = span(TEXT, "undefined");
    set(&mut h, "rust-analyzer", vec![error(undefined.clone())]);
    assert_eq!(squiggles(&mut h), vec![undefined.clone()]);
    // The whole line is marked in the gutter.
    let line = span(TEXT, "    let beta = undefined;");
    let marks =
        h.cx.read(|cx| h.editor.read(cx).diagnostic_gutter_marks(cx));
    assert_eq!(marks, vec![line]);
    // A warning on the same line: still one mark (the worst), two squiggles.
    let mut warning = error(span(TEXT, "beta"));
    warning.severity = Severity::Warning;
    set(&mut h, "clippy", vec![warning]);
    assert_eq!(squiggles(&mut h).len(), 2);
    assert_eq!(
        h.cx.read(|cx| h.editor.read(cx).diagnostic_gutter_marks(cx))
            .len(),
        1
    );
    // One server's clear leaves the other's.
    set(&mut h, "rust-analyzer", Vec::new());
    assert_eq!(squiggles(&mut h), vec![span(TEXT, "beta")]);
}

#[test]
fn squiggles_follow_edits_above_them() {
    let mut h = open(TEXT);
    let undefined = span(TEXT, "undefined");
    set(&mut h, "s", vec![error(undefined.clone())]);
    // Someone else adds a line at the top.
    h.remote(&[(0..0, "use std::fmt;\n")]);
    let moved = undefined.start + 14..undefined.end + 14;
    assert_eq!(squiggles(&mut h), vec![moved.clone()]);
    assert_eq!(
        h.cx.read(|cx| h.editor.read(cx).diagnostics())[0].range,
        moved
    );
    // The user types on the line above.
    let alpha = h.text().find("alpha").unwrap();
    h.with(|editor, _, cx| editor.set_selections(&[alpha..alpha], cx));
    h.type_text("my_");
    let moved = moved.start + 3..moved.end + 3;
    assert_eq!(squiggles(&mut h), vec![moved.clone()]);
    assert_eq!(&h.text()[moved], "undefined");
}

/// The pointer at the middle of `range`, then the hover hook's delay.
fn rest_on(h: &mut Harness, range: Range<usize>) {
    let bounds =
        h.cx.read(|cx| h.editor.read(cx).bounds_of(range, cx))
            .expect("laid out");
    let at = bounds.center();
    h.cx.update_window(h.window, |_, window, cx| window.simulate_mouse_move(at, cx))
        .unwrap();
    h.cx.executor().advance_clock(Duration::from_millis(300));
    h.frame();
}

#[test]
fn hover_shows_the_message_and_a_quick_fix_that_is_reported() {
    let mut h = open(TEXT);
    let undefined = span(TEXT, "undefined");
    set(&mut h, "s", vec![error(undefined.clone())]);
    h.frame();
    let asked: Rc<RefCell<Vec<HoverRequested>>> = Rc::default();
    let chosen: Rc<RefCell<Vec<QuickFixChosen>>> = Rc::default();
    let editor = h.editor.clone();
    let (a, c) = (asked.clone(), chosen.clone());
    let _subs = h.cx.update(|cx| {
        (
            cx.subscribe(&editor, move |_, e: &HoverRequested, _| {
                a.borrow_mut().push(e.clone())
            }),
            cx.subscribe(&editor, move |_, e: &QuickFixChosen, _| {
                c.borrow_mut().push(e.clone())
            }),
        )
    });
    rest_on(&mut h, undefined.clone());
    let request = asked.borrow().last().cloned().expect("a hover request");
    assert_eq!(request.range, undefined);
    assert_eq!(request.diagnostics.len(), 1);
    // The card shows the message at once, then the docs and the fix.
    let card =
        h.cx.read(|cx| h.editor.read(cx).hover_card().cloned())
            .expect("a card");
    assert_eq!(
        card.diagnostics[0].message.as_ref(),
        "cannot find value `undefined`"
    );
    h.with(|editor, _, cx| {
        editor.set_hover_content(
            request.id,
            Some("```rust\nlet beta: i32\n```".into()),
            vec![QuickFix {
                title: "Declare `undefined`".into(),
                handle: "fix-1".into(),
                preferred: true,
            }],
            cx,
        )
    });
    h.frame();
    h.cx.update_window(h.window, |_, window, cx| {
        assert!(window.try_find("hover-docs").is_some());
        assert!(window.try_find(("hover-diagnostic", 0usize)).is_some());
        window.click(gpui_kit::ElementId::NamedInteger("hover-fix".into(), 0), cx);
    })
    .unwrap();
    assert_eq!(chosen.borrow()[0].handle.as_ref(), "fix-1");
    assert!(h.cx.read(|cx| h.editor.read(cx).hover_card().is_none()));
}

#[test]
fn hover_on_a_plain_symbol_asks_and_closes_with_nothing_to_say() {
    let mut h = open(TEXT);
    let asked: Rc<RefCell<Vec<HoverRequested>>> = Rc::default();
    let editor = h.editor.clone();
    let a = asked.clone();
    let _sub = h.cx.update(|cx| {
        cx.subscribe(&editor, move |_, e: &HoverRequested, _| {
            a.borrow_mut().push(e.clone())
        })
    });
    rest_on(&mut h, span(TEXT, "alpha"));
    let request = asked.borrow().last().cloned().expect("a hover request");
    assert_eq!(request.range, span(TEXT, "alpha"));
    assert!(request.diagnostics.is_empty());
    // Nothing shows until the server answers.
    assert!(h.cx.read(|cx| h.editor.read(cx).hover_card().is_none()));
    h.with(|editor, _, cx| {
        editor.set_hover_content(request.id, Some("**alpha**: i32".into()), vec![], cx)
    });
    assert!(h.cx.read(|cx| h.editor.read(cx).hover_card().is_some()));
    // Typing closes it.
    h.type_text("x");
    assert!(h.cx.read(|cx| h.editor.read(cx).hover_card().is_none()));
}

#[test]
fn the_hover_card_stays_inside_a_narrow_editor_and_wraps_long_words() {
    let text = format!(
        "fn main() {{\n    let {} = undefined;\n}}\n",
        "x".repeat(14)
    );
    let mut h = super::tests::open_sized(&text, 320., 400.);
    let undefined = span(&text, "undefined");
    let mut d = error(undefined.clone());
    d.message = "y".repeat(300).into();
    set(&mut h, "s", vec![d]);
    h.frame();
    rest_on(&mut h, undefined);
    let frame = h.cx.read(|cx| h.editor.read(cx).overlays.frame()).unwrap();
    let card = h.find("hover-card").expect("a card");
    assert!(
        card.origin.x >= frame.origin.x && card.right() <= frame.right(),
        "{card:?} in {frame:?}"
    );
    assert!(
        card.size.height > px(60.),
        "the long word wrapped: {card:?}"
    );
}
