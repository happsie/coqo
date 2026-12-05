// SPDX-License-Identifier: Apache-2.0

//! The diff facade on GPUI's headless test platform.

use gpui_kit::{
    AnyWindowHandle, Bounds, Context, IntoElement, ParentElement as _, Point, Render,
    TestAppContext, WindowBounds, WindowOptions, div, px, size,
};

use super::*;
use crate::Appearance;

const PATCH: &str = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,9 +1,9 @@
 fn one() {}
 fn two() {}
 fn three() {}
 fn four() {}
-fn five() { let total = 1; }
+fn five() { let total = 2; }
 fn six() {}
 fn seven() {}
 fn eight() {}
 fn nine() {}
";

struct Host {
    viewer: DiffViewer,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(DiffBody::new(&self.viewer).size_full())
    }
}

fn open() -> (TestAppContext, AnyWindowHandle, DiffViewer) {
    let cx = TestAppContext::single();
    let (window, host) = cx.update(|cx| {
        crate::init(Appearance::Dark, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(900.), px(600.)),
            })),
            ..Default::default()
        };
        crate::open_window(options, cx, |_, cx| {
            let viewer = DiffViewer::new(DiffMode::Split, cx);
            cx.new(|_| Host { viewer })
        })
        .expect("open window")
    });
    let viewer = cx.read(|cx| host.read(cx).viewer.clone());
    (cx, window, viewer)
}

fn frame(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
}

#[test]
fn modes_round_trip_through_their_names() {
    for mode in [DiffMode::Split, DiffMode::Unified] {
        assert_eq!(DiffMode::parse(mode.as_str()), Some(mode));
        assert_eq!(mode.toggled().toggled(), mode);
    }
    assert_eq!(DiffMode::parse("sideways"), None);
}

#[test]
fn a_patch_shows_and_folds_its_unchanged_lines() {
    let (mut cx, window, viewer) = open();
    cx.update(|cx| {
        viewer
            .set_patches(
                &[Patch {
                    text: PATCH.into(),
                    language: None,
                }],
                cx,
            )
            .unwrap()
    });
    frame(&mut cx, window);
    cx.read(|cx| {
        assert_eq!(viewer.paths(cx), [SharedString::from("src/lib.rs")]);
        assert_eq!(viewer.mode(cx), DiffMode::Split);
        // Lines 1 and 9 are folded away, but still in the patch.
        assert!(viewer.has_line(&LineRef::new("src/lib.rs", Side::Old, 1), cx));
        assert!(viewer.has_line(&LineRef::new("src/lib.rs", Side::New, 9), cx));
        assert!(!viewer.has_line(&LineRef::new("src/lib.rs", Side::New, 10), cx));
    });

    cx.update(|cx| viewer.set_mode(DiffMode::Unified, cx));
    frame(&mut cx, window);
    assert_eq!(cx.read(|cx| viewer.mode(cx)), DiffMode::Unified);
}

#[test]
fn selections_use_coqo_line_addresses() {
    let (mut cx, window, viewer) = open();
    cx.update(|cx| {
        viewer
            .set_patches(
                &[Patch {
                    text: PATCH.into(),
                    language: Some("rust".into()),
                }],
                cx,
            )
            .unwrap()
    });
    frame(&mut cx, window);
    let range = LineRange {
        path: "src/lib.rs".into(),
        start: (Side::Old, 5),
        end: (Side::New, 5),
    };
    cx.update(|cx| viewer.set_selection(Some(&range), cx));
    assert_eq!(cx.read(|cx| viewer.selection(cx)), Some(range.clone()));
    assert_eq!(range.first(), LineRef::new("src/lib.rs", Side::Old, 5));
    assert_eq!(range.last(), LineRef::new("src/lib.rs", Side::New, 5));
    cx.update(|cx| viewer.set_selection(None, cx));
    assert_eq!(cx.read(|cx| viewer.selection(cx)), None);
}

#[test]
fn a_malformed_patch_is_an_error() {
    let (cx, _, viewer) = open();
    let err = cx.update(|cx| {
        viewer.set_patches(
            &[Patch {
                text: "--- a/x\n+++ b/x\n@@ nonsense @@\n".into(),
                language: None,
            }],
            cx,
        )
    });
    assert!(err.is_err());
}

#[test]
fn word_level_emphasis_is_on() {
    let (cx, _, viewer) = open();
    cx.read(|cx| {
        assert_eq!(
            viewer.state.read(cx).inline_unit(),
            Some(DiffInlineUnit::Word)
        );
        assert_eq!(viewer.state.read(cx).context_lines(), Some(CONTEXT_LINES));
    });
}

#[test]
fn the_place_survives_a_new_patch_when_restored() {
    let (mut cx, window, viewer) = open();
    let mut text = String::from("--- a/f.rs\n+++ b/f.rs\n@@ -1,40 +1,40 @@\n");
    for i in 1..=40 {
        if i == 20 {
            text.push_str("-old twenty\n+new twenty\n");
        } else {
            text.push_str(&format!(" line {i}\n"));
        }
    }
    let patch = Patch {
        text,
        language: None,
    };
    cx.update(|cx| {
        viewer
            .set_patches(std::slice::from_ref(&patch), cx)
            .unwrap()
    });
    frame(&mut cx, window);
    assert!(cx.read(|cx| viewer.place(cx)).opened.is_empty());
    // Opening the fold at the end opens a run.
    let at = LineRef::new("f.rs", Side::New, 38);
    cx.update(|cx| viewer.scroll_to(&at, cx));
    frame(&mut cx, window);
    let place = cx.read(|cx| viewer.place(cx));
    assert_eq!(place.opened.len(), 1, "{place:?}");
    // A new patch resets it; restoring brings it back.
    cx.update(|cx| {
        viewer
            .set_patches(std::slice::from_ref(&patch), cx)
            .unwrap()
    });
    frame(&mut cx, window);
    assert!(cx.read(|cx| viewer.place(cx)).opened.is_empty());
    let shown = cx.update(|cx| viewer.restore(&place, cx));
    frame(&mut cx, window);
    assert!(shown);
    assert_eq!(cx.read(|cx| viewer.place(cx)).opened, place.opened);
}

#[test]
fn the_lines_on_screen_are_readable() {
    let (mut cx, window, viewer) = open();
    // Nothing drawn yet: nothing on screen.
    assert!(cx.read(|cx| viewer.visible_lines(cx)).is_empty());
    let mut text = String::from("--- a/f.rs\n+++ b/f.rs\n@@ -1,200 +1,200 @@\n");
    // A change every fourth line, so nothing folds and the body is long.
    for i in 1..=200 {
        if i % 4 == 2 {
            text.push_str(&format!("-old {i}\n+new {i}\n"));
        } else {
            text.push_str(&format!(" line {i}\n"));
        }
    }
    let patch = Patch {
        text,
        language: None,
    };
    cx.update(|cx| viewer.set_patches(&[patch], cx).unwrap());
    frame(&mut cx, window);
    frame(&mut cx, window);
    // The first change, both sides of it, and not the far one.
    let shown = cx.read(|cx| viewer.visible_lines(cx));
    assert!(
        shown.contains(&LineRef::new("f.rs", Side::Old, 2)),
        "{shown:?}"
    );
    assert!(shown.contains(&LineRef::new("f.rs", Side::New, 2)));
    assert!(!shown.contains(&LineRef::new("f.rs", Side::New, 182)));
    // Scrolled to the far change, it is on screen and the first is not.
    let far = LineRef::new("f.rs", Side::New, 182);
    cx.update(|cx| viewer.scroll_to(&far, cx));
    frame(&mut cx, window);
    frame(&mut cx, window);
    let shown = cx.read(|cx| viewer.visible_lines(cx));
    assert!(shown.contains(&far), "{shown:?}");
    assert!(!shown.contains(&LineRef::new("f.rs", Side::New, 2)));
}
