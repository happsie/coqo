// SPDX-License-Identifier: Apache-2.0

//! Word completion (#196) in the completion menu (#504), in a headless
//! editor.

// `&[a..b]` is a list of one selection here.
#![allow(clippy::single_range_in_vec_init)]

use super::tests::{Harness, open};
use super::*;

/// The labels the completion menu shows, and whether it shows.
fn menu(h: &mut Harness) -> (bool, Vec<String>) {
    h.cx.read(|cx| {
        let rows = h.editor.read(cx).completion_rows();
        (
            !rows.is_empty(),
            rows.into_iter().map(|(label, _)| label).collect(),
        )
    })
}

const WORDS: &str = "fn calculate_total() {}\nfn calm() {}\nfn main() {\n    let calendar = 1;\n    // calibrate_me\n    ca";

fn words_harness(on: bool) -> Harness {
    let mut h = open(WORDS);
    h.with(|editor, _, cx| {
        editor.set_language(Some("rust"), cx);
        editor.set_word_completion(on, cx);
        editor.set_selections(&[WORDS.len()..WORDS.len()], cx);
    });
    h
}

#[test]
fn words_complete_from_the_buffer_with_symbols_first_and_no_comment_words() {
    let mut h = words_harness(true);
    h.type_text("l");
    let (open, labels) = menu(&mut h);
    assert!(open, "the menu opens");
    // The functions (symbols) rank before the plain word.
    assert_eq!(
        labels.first().map(String::as_str),
        Some("calm"),
        "{labels:?}"
    );
    assert!(labels.contains(&"calendar".to_owned()), "{labels:?}");
    assert!(
        !labels.contains(&"calibrate_me".to_owned()),
        "comments are not words: {labels:?}"
    );
    // Typing on narrows the same list.
    h.type_text("c");
    let (_, labels) = menu(&mut h);
    assert_eq!(labels, ["calculate_total"]);
}

#[test]
fn words_come_from_the_other_open_buffers_too() {
    let mut h = words_harness(true);
    let window = h.window;
    let _other =
        h.cx.update_window(window, |_, window, cx| {
            cx.new(|cx| {
                let mut editor = CodeEditor::new("let calibration_rate = 2;", window, cx);
                editor.set_language(Some("rust"), cx);
                editor.set_word_completion(true, cx);
                editor
            })
        })
        .unwrap();
    h.type_text("l");
    h.type_text("i");
    let (_, labels) = menu(&mut h);
    assert!(
        labels.contains(&"calibration_rate".to_owned()),
        "{labels:?}"
    );
}

#[test]
fn no_words_are_offered_with_word_completion_off() {
    let mut h = words_harness(false);
    h.type_text("l");
    let (open, labels) = menu(&mut h);
    assert!(!open && labels.is_empty(), "{labels:?}");
}
