// SPDX-License-Identifier: Apache-2.0

//! Folding by `coqo-syntax`'s fold queries (#195), headless.

// `&[a..a]` is a list of one cursor here, not a mistaken range literal.
#![allow(clippy::single_range_in_vec_init)]

use gpui_kit::{
    AnyWindowHandle, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size,
};

use super::*;
use crate::Appearance;
use gpui_kit::test::TestWindowExt as _;

const RUST: &str = include_str!("../../../syntax/tests/fixtures/sample.rs");
const JAVA: &str = include_str!("../../../syntax/tests/fixtures/Sample.java");
const KOTLIN: &str = include_str!("../../../syntax/tests/fixtures/Sample.kt");
const TS: &str = include_str!("../../../syntax/tests/fixtures/sample.ts");
const TSX: &str = include_str!("../../../syntax/tests/fixtures/sample.tsx");
const GO: &str = include_str!("../../../syntax/tests/fixtures/sample.go");
const PHP: &str = include_str!("../../../syntax/tests/fixtures/sample.php");

struct Harness {
    cx: TestAppContext,
    window: AnyWindowHandle,
    editor: Entity<CodeEditor>,
}

fn open(path: &str, text: &str) -> Harness {
    let cx = TestAppContext::single();
    let (path, text) = (path.to_owned(), text.to_owned());
    let (window, editor) = cx.update(|cx| {
        crate::init(Appearance::Dark, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(800.), px(600.)),
            })),
            ..Default::default()
        };
        crate::open_window(options, cx, |window, cx| {
            cx.new(|cx| {
                let mut editor = CodeEditor::new(text.clone(), window, cx);
                editor.set_language(language_for(&path, &text), cx);
                editor
            })
        })
        .expect("open editor window")
    });
    let mut h = Harness { cx, window, editor };
    h.frame();
    h
}

impl Harness {
    fn frame(&mut self) {
        self.cx
            .update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        self.cx.run_until_parked();
    }

    fn with<R>(
        &mut self,
        f: impl FnOnce(&mut CodeEditor, &mut Window, &mut Context<CodeEditor>) -> R,
    ) -> R {
        let editor = self.editor.clone();
        let result = self
            .cx
            .update_window(self.window, |_, window, cx| {
                editor.update(cx, |editor, cx| f(editor, window, cx))
            })
            .unwrap();
        self.frame();
        result
    }

    /// The (first, last) lines of the editor's fold candidates.
    fn candidates(&mut self) -> Vec<(usize, usize)> {
        self.cx.read(|cx| {
            self.editor
                .read(cx)
                .state
                .read(cx)
                .fold_candidates()
                .iter()
                .map(|c| (c.start_line, c.end_line))
                .collect()
        })
    }

    fn folded(&mut self) -> Vec<usize> {
        self.cx.read(|cx| self.editor.read(cx).folded_lines(cx))
    }

    fn kinds(&mut self) -> Vec<(usize, FoldKind)> {
        self.cx.read(|cx| self.editor.read(cx).fold_lines())
    }
}

/// 0-based line of the first line containing `needle`.
fn line_of(text: &str, needle: &str) -> usize {
    let at = text.find(needle).unwrap_or_else(|| panic!("no {needle}"));
    text[..at].matches('\n').count()
}

#[test]
fn fold_regions_per_language() {
    // (path, text, a line that must be a region, a run of imports or comments)
    let cases: [(&str, &str, &str, (&str, FoldKind)); 7] = [
        (
            "a.rs",
            RUST,
            "pub mod shapes",
            ("use std::collections", FoldKind::Imports),
        ),
        (
            "Sample.java",
            JAVA,
            "public class Sample",
            ("import java.util.List", FoldKind::Imports),
        ),
        (
            "Sample.kt",
            KOTLIN,
            "class Circle",
            ("import ", FoldKind::Imports),
        ),
        ("a.ts", TS, "class Circle", ("import ", FoldKind::Imports)),
        (
            "a.tsx",
            TSX,
            "function Card",
            ("return (", FoldKind::Region),
        ),
        ("a.go", GO, "func Describe", ("import (", FoldKind::Imports)),
        (
            "a.php",
            PHP,
            "class CheckoutService",
            ("use Shop\\Cart", FoldKind::Imports),
        ),
    ];
    for (path, text, region, (run, kind)) in cases {
        let mut h = open(path, text);
        let kinds = h.kinds();
        let region_line = line_of(text, region);
        assert!(
            kinds.contains(&(region_line, FoldKind::Region)),
            "{path}: no region at line {region_line}: {kinds:?}"
        );
        let run_line = line_of(text, run);
        assert!(
            kinds.contains(&(run_line, kind)),
            "{path}: no {kind:?} at line {run_line}: {kinds:?}"
        );
        // The editor folds by exactly these ranges: the highlighter's generic
        // ones (every multi-line node) never replace them.
        let starts: Vec<usize> = h.candidates().iter().map(|c| c.0).collect();
        let expected: Vec<usize> = kinds.iter().map(|k| k.0).collect();
        assert_eq!(starts, expected, "{path}");
    }
}

#[test]
fn a_run_of_imports_folds_whole() {
    let mut h = open("a.rs", RUST);
    let first = line_of(RUST, "use std::collections");
    // Three `use` lines, then a blank: the fold ends on the blank line, so
    // the imports hide entirely.
    assert!(h.candidates().contains(&(first, first + 3)));
    h.with(|editor, _, cx| editor.fold_imports(cx));
    assert_eq!(h.folded(), [first]);
}

#[test]
fn fold_all_and_unfold_all() {
    let mut h = open("a.rs", RUST);
    let all: Vec<usize> = h.candidates().iter().map(|c| c.0).collect();
    h.with(|editor, _, cx| editor.fold_all(cx));
    assert_eq!(h.folded(), all);
    h.with(|editor, _, cx| editor.unfold_all(cx));
    assert!(h.folded().is_empty());
    // Folding one by its start line, as the gutter does.
    let main = line_of(RUST, "fn main");
    assert!(h.with(|editor, _, cx| editor.set_folded(main, true, cx)));
    assert_eq!(h.folded(), [main]);
    // Not every line starts a fold.
    assert!(!h.with(|editor, _, cx| editor.set_folded(0, true, cx)));
}

#[test]
fn folds_survive_an_edit_that_does_not_touch_them() {
    let mut h = open("a.rs", RUST);
    let main = line_of(RUST, "fn main");
    let shapes = line_of(RUST, "pub mod shapes");
    h.with(|editor, _, cx| {
        editor.set_folded(main, true, cx);
        editor.set_folded(shapes, true, cx);
    });
    assert_eq!(h.folded(), [shapes, main]);

    // A line typed above both: they shift down with their text.
    h.with(|editor, window, cx| {
        editor.set_selections(&[0..0], cx);
        editor.type_text("// a new first line\n", window, cx);
    });
    assert_eq!(h.folded(), [shapes + 1, main + 1]);
    assert!(h.kinds().contains(&(main + 1, FoldKind::Region)));

    // A remote edit between them, in the open `Color` enum.
    let text = h.cx.read(|cx| h.editor.read(cx).text(cx));
    let at = text.find("Red,").unwrap();
    h.with(|editor, window, cx| {
        editor.apply_remote_edits(&[(at..at, "Blue,\n    ".to_owned())], window, cx)
    });
    assert_eq!(h.folded(), [shapes + 1, main + 2]);

    // Still the right region: unfolding `main` and folding it again works.
    h.with(|editor, _, cx| editor.set_folded(main + 2, false, cx));
    assert_eq!(h.folded(), [shapes + 1]);
}

#[test]
fn an_edit_inside_a_fold_changes_only_that_fold() {
    let mut h = open("a.rs", RUST);
    let main = line_of(RUST, "fn main");
    let shapes = line_of(RUST, "pub mod shapes");
    h.with(|editor, _, cx| {
        editor.set_folded(main, true, cx);
        editor.set_folded(shapes, true, cx);
    });
    // Typing inside the open enum opens nothing else.
    let at = RUST.find("Red,").unwrap();
    h.with(|editor, window, cx| {
        editor.set_selections(&[at..at], cx);
        editor.type_text("// x\n    ", window, cx);
    });
    assert_eq!(h.folded(), [shapes, main + 1]);
}

#[test]
fn jumping_into_a_fold_opens_it() {
    let mut h = open("a.rs", RUST);
    h.with(|editor, _, cx| editor.fold_all(cx));
    let inside = RUST.find("3.14").unwrap();
    h.with(|editor, window, cx| editor.go_to(inside, window, cx));
    let area = line_of(RUST, "fn area(&self) -> f64 {\n            3.14");
    let shapes = line_of(RUST, "pub mod shapes");
    let imp = line_of(RUST, "impl Shape for Circle");
    let folded = h.folded();
    for open in [shapes, imp, area] {
        assert!(!folded.contains(&open), "{open} still folded: {folded:?}");
    }
    // Folds elsewhere stay.
    assert!(folded.contains(&line_of(RUST, "fn main")));
}

#[test]
fn languages_without_queries_keep_the_generic_folds() {
    let mut h = open("notes.txt", "one\ntwo\nthree\n");
    assert!(h.kinds().is_empty());
    assert!(h.candidates().is_empty());
}
