// SPDX-License-Identifier: Apache-2.0

//! Headless tests (GPUI's test platform: no window on screen, no GPU) for
//! remote edits, in the spirit of `docs/spikes/s6-buffers/editor-map`.

// `&[a..b]` is a list of one selection here, not a mistaken range literal.
#![allow(clippy::single_range_in_vec_init)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{
    AnyWindowHandle, Bounds, EntityInputHandler as _, Keystroke, Point, TestAppContext,
    WindowBounds, WindowOptions, px, size,
};

use super::*;
use crate::Appearance;
use gpui_kit::test::TestWindowExt as _;

#[cfg(target_os = "macos")]
const UNDO: &str = "cmd-z";
#[cfg(not(target_os = "macos"))]
const UNDO: &str = "ctrl-z";
#[cfg(target_os = "macos")]
const REDO: &str = "cmd-shift-z";
#[cfg(not(target_os = "macos"))]
const REDO: &str = "ctrl-y";

const TEXT: &str = "fn main() {\n    let alpha = 1;\n    let beta = 2;\n    let gamma = 3;\n}\n";

pub(super) struct Harness {
    pub(super) cx: TestAppContext,
    pub(super) window: AnyWindowHandle,
    pub(super) editor: Entity<CodeEditor>,
    /// Every `EditorEdits` the wrapper emitted.
    events: Rc<RefCell<Vec<EditorEdits>>>,
    /// Every raw `InputEditsEvent` gpui-component emitted, as byte ranges.
    raw: Rc<RefCell<Vec<Range<usize>>>>,
    _subscriptions: Vec<Subscription>,
}

pub(super) fn open(text: &str) -> Harness {
    open_sized(text, 800., 600.)
}

pub(super) fn open_sized(text: &str, width: f32, height: f32) -> Harness {
    let cx = TestAppContext::single();
    let text = text.to_owned();
    let (window, editor) = cx.update(|cx| {
        crate::init(Appearance::Dark, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(width), px(height)),
            })),
            ..Default::default()
        };
        crate::open_window(options, cx, |window, cx| {
            cx.new(|cx| CodeEditor::new(text, window, cx))
        })
        .expect("open editor window")
    });
    let events: Rc<RefCell<Vec<EditorEdits>>> = Rc::default();
    let raw: Rc<RefCell<Vec<Range<usize>>>> = Rc::default();
    let subscriptions = cx.update(|cx| {
        let sink = events.clone();
        let wrapper = cx.subscribe(&editor, move |_, event: &EditorEdits, _| {
            sink.borrow_mut().push(event.clone());
        });
        let sink = raw.clone();
        let state = editor.read(cx).state.clone();
        let raw_sub = cx.subscribe(&state, move |_, event: &InputEditsEvent, _| {
            for (edit, _) in event.edits() {
                sink.borrow_mut().push(edit.start_byte..edit.old_end_byte);
            }
        });
        vec![wrapper, raw_sub]
    });
    let mut h = Harness {
        cx,
        window,
        editor,
        events,
        raw,
        _subscriptions: subscriptions,
    };
    h.with(|editor, window, cx| {
        editor.state.update(cx, |state, cx| state.focus(window, cx));
    });
    h
}

impl Harness {
    /// Run `f` against the editor, then render a frame and settle.
    pub(super) fn with<R>(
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

    pub(super) fn frame(&mut self) {
        self.cx
            .update_window(self.window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        self.cx.run_until_parked();
    }

    pub(super) fn press(&mut self, keys: &'static str) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse(keys).unwrap(), cx);
            })
            .unwrap();
        self.frame();
    }

    /// Type `text` at every cursor, as a keystroke does.
    pub(super) fn type_text(&mut self, text: &str) {
        self.with(|editor, window, cx| {
            editor.state.update(cx, |state, cx| {
                state.replace_text_in_range(None, text, window, cx)
            });
        });
    }

    pub(super) fn text(&mut self) -> String {
        self.cx.read(|cx| self.editor.read(cx).text(cx))
    }

    fn selections(&mut self) -> Vec<Range<usize>> {
        self.cx.read(|cx| self.editor.read(cx).selections(cx))
    }

    pub(super) fn remote(&mut self, edits: &[(Range<usize>, &str)]) {
        let edits: Vec<TextEdit> = edits
            .iter()
            .map(|(range, text)| (range.clone(), (*text).to_owned()))
            .collect();
        self.with(|editor, window, cx| editor.apply_remote_edits(&edits, window, cx));
    }

    fn take_events(&mut self) -> (Vec<EditorEdits>, Vec<Range<usize>>) {
        (
            std::mem::take(&mut *self.events.borrow_mut()),
            std::mem::take(&mut *self.raw.borrow_mut()),
        )
    }
}

fn at(text: &str, needle: &str) -> usize {
    text.find(needle)
        .unwrap_or_else(|| panic!("{needle:?} in {text:?}"))
}

fn span(text: &str, needle: &str) -> Range<usize> {
    let start = at(text, needle);
    start..start + needle.len()
}

/// The acceptance test of #145: two cursors and a selection, a remote insert
/// above them, then Ctrl+Z.
#[test]
fn remote_insert_above_keeps_cursors_selection_and_undo() {
    let mut h = open(TEXT);

    // The user types first, so there is local history Ctrl+Z could revert.
    let end = TEXT.len();
    h.with(|editor, _, cx| editor.set_selections(&[end..end], cx));
    h.type_text("// user\n");
    let (events, raw) = h.take_events();
    assert_eq!(raw, vec![end..end], "the local edit reaches gpui-component");
    assert_eq!(
        events,
        vec![EditorEdits {
            origin: EditOrigin::Local,
            edits: vec![(end..end, "// user\n".to_owned())],
        }],
        "local edits are reported as local, in byte ranges"
    );

    // Two cursors and a selection.
    let text = h.text();
    let alpha = at(&text, "alpha");
    let beta = at(&text, "beta");
    let gamma = span(&text, "gamma");
    h.with(|editor, _, cx| editor.set_selections(&[alpha..alpha, beta..beta, gamma.clone()], cx));
    assert_eq!(
        h.selections(),
        vec![alpha..alpha, beta..beta, gamma.clone()]
    );

    // An agent adds a header above all of them.
    let header = "// agent: added a header\n";
    h.remote(&[(0..0, header)]);
    let text = h.text();
    assert!(text.starts_with(header));

    let selections = h.selections();
    assert_eq!(selections.len(), 3, "no cursor is dropped: {selections:?}");
    assert!(
        text[selections[0].start..].starts_with("alpha"),
        "{selections:?}"
    );
    assert!(selections[0].is_empty());
    assert!(
        text[selections[1].start..].starts_with("beta"),
        "{selections:?}"
    );
    assert!(selections[1].is_empty());
    assert_eq!(&text[selections[2].clone()], "gamma");

    // No echo: gpui-component emitted nothing, and the wrapper flagged it remote.
    let (events, raw) = h.take_events();
    assert!(
        raw.is_empty(),
        "remote edits emit no InputEditsEvent: {raw:?}"
    );
    assert_eq!(
        events,
        vec![EditorEdits {
            origin: EditOrigin::Remote,
            edits: vec![(0..0, header.to_owned())],
        }]
    );

    // Ctrl+Z (no Coqo undo installed yet) does not revert the agent's header.
    h.press(UNDO);
    h.press(UNDO);
    let text = h.text();
    assert!(
        text.starts_with(header),
        "undo reverted the remote edit: {text:?}"
    );
    assert!(
        text.ends_with("// user\n"),
        "undo replayed at a stale offset: {text:?}"
    );
    assert_eq!(h.take_events().1, Vec::<Range<usize>>::new());
}

#[test]
fn history_handler_replaces_the_built_in_undo() {
    let mut h = open(TEXT);
    let end = TEXT.len();
    h.with(|editor, _, cx| editor.set_selections(&[end..end], cx));
    h.type_text("x");

    let calls: Rc<RefCell<Vec<HistoryAction>>> = Rc::default();
    let sink = calls.clone();
    h.with(|editor, _, _| {
        editor.set_history_handler(move |_, action, _, _| sink.borrow_mut().push(action))
    });
    h.press(UNDO);
    h.press(REDO);
    assert_eq!(*calls.borrow(), [HistoryAction::Undo, HistoryAction::Redo]);
    assert!(
        h.text().ends_with("}\nx"),
        "the built-in history must not run while a handler is installed"
    );

    // Without the handler, the built-in history is back.
    h.with(|editor, _, _| editor.clear_history_handler());
    h.press(UNDO);
    assert_eq!(h.text(), TEXT);
    assert_eq!(calls.borrow().len(), 2);
}

#[test]
fn insert_at_a_cursor_goes_after_it_and_selection_end_sticks_right() {
    let mut h = open(TEXT);
    let beta = at(TEXT, "beta");
    let gamma = span(TEXT, "gamma");
    h.with(|editor, _, cx| editor.set_selections(&[beta..beta, gamma.clone()], cx));

    // Others insert exactly at the cursor, at the selection's start and at its end.
    h.remote(&[
        (beta..beta, "AA"),
        (gamma.start..gamma.start, "<"),
        (gamma.end..gamma.end, ">"),
    ]);
    let text = h.text();
    assert!(text.contains("let AAbeta = 2;"));
    assert!(text.contains("let <gamma> = 3;"));

    let selections = h.selections();
    // The cursor stays left of the text inserted at it.
    assert_eq!(selections[0], beta..beta);
    assert!(text[selections[0].start..].starts_with("AAbeta"));
    // The selection's start stays left and its end sticks right.
    assert_eq!(&text[selections[1].clone()], "<gamma>");
}

#[test]
fn remote_edits_below_and_around_cursors() {
    let mut h = open(TEXT);
    let alpha = at(TEXT, "alpha");
    let beta = span(TEXT, "beta");
    let inside_beta = beta.start + 2;
    h.with(|editor, _, cx| editor.set_selections(&[alpha..alpha, inside_beta..inside_beta], cx));

    // Below the cursors: nothing moves. Replacing the word the second cursor is
    // in: that cursor collapses to the start of the replacement.
    h.remote(&[
        (beta.clone(), "delta"),
        (TEXT.len() - 2..TEXT.len() - 2, "// tail\n"),
    ]);
    let text = h.text();
    assert!(text.contains("let delta = 2;"));
    assert!(text.ends_with("// tail\n}\n"));
    assert_eq!(h.selections(), vec![alpha..alpha, beta.start..beta.start]);

    // A deletion before the cursors shifts them left, still on their text.
    h.remote(&[(0..3, "")]);
    let text = h.text();
    let selections = h.selections();
    assert!(text.starts_with("main()"));
    assert!(text[selections[0].start..].starts_with("alpha"));
    assert!(text[selections[1].start..].starts_with("delta"));
}

#[test]
fn remote_edits_apply_to_a_read_only_editor_too() {
    let mut h = open(TEXT);
    h.with(|editor, window, cx| {
        editor
            .state
            .update(cx, |state, cx| state.set_readonly(true, cx));
        editor.apply_remote_edits(&[(0..0, "// ro\n".to_owned())], window, cx);
    });
    assert!(h.text().starts_with("// ro\n"));
}

#[test]
fn disjoint_allows_touching_and_rejects_overlap() {
    let e = |r: Range<usize>| (r, String::new());
    assert!(disjoint(&[e(0..0), e(0..2), e(2..2), e(5..9)]));
    assert!(disjoint(&[e(5..9), e(0..2)]));
    assert!(!disjoint(&[e(0..3), e(2..4)]));
}

// ---- markers and the anchored overlay ---------------------------------------

/// A plain view to anchor.
pub(super) struct Card(pub(super) f32);

impl Render for Card {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().id("card").h(px(self.0)).w_full()
    }
}

impl Harness {
    pub(super) fn find(
        &mut self,
        id: impl Into<gpui_kit::ElementId>,
    ) -> Option<Bounds<gpui_kit::Pixels>> {
        let id = id.into();
        self.cx
            .update_window(self.window, |_, window, _| {
                window.try_find(id).map(|e| e.bounds())
            })
            .unwrap()
    }

    fn marker(&mut self, id: u64) -> Option<Bounds<gpui_kit::Pixels>> {
        self.find(gpui_kit::ElementId::NamedInteger("code-marker".into(), id))
    }

    fn marker_lines(&mut self) -> Vec<(u64, Range<usize>)> {
        self.cx.read(|cx| self.editor.read(cx).marker_lines(cx))
    }
}

fn beta_marker(text: &str) -> CodeMarker {
    let start = at(text, "    let beta");
    CodeMarker {
        id: 7,
        range: start..at(text, "    let gamma"),
        color: gpui_kit::red(),
        ..Default::default()
    }
}

#[test]
fn markers_sit_on_their_lines_and_follow_edits() {
    let mut h = open(TEXT);
    h.with(|editor, _, cx| editor.set_markers(vec![beta_marker(TEXT)], cx));
    h.frame();
    let marker = h.marker(7).expect("the marker's diamond is drawn");
    // The diamond is on line 2, where the cursor is drawn when it is there.
    let beta = at(TEXT, "    let beta");
    h.with(|editor, _, cx| editor.set_selections(&[beta..beta], cx));
    let cursor = h.cx.read(|cx| {
        h.editor
            .read(cx)
            .state
            .read(cx)
            .cursor_layout()
            .map(|(bounds, _)| bounds)
            .expect("a laid-out cursor")
    });
    assert!(
        (cursor.center().y - marker.center().y).abs() < px(3.),
        "cursor {cursor:?}, marker {marker:?}"
    );
    assert_eq!(h.marker_lines(), vec![(7, 2..3)]);

    // A line typed above moves it down a line.
    h.with(|editor, _, cx| editor.set_selections(&[0..0], cx));
    h.type_text("// one more\n");
    h.frame();
    let moved = h.marker(7).expect("still drawn");
    assert_eq!(moved.origin.y - marker.origin.y, px(CODE_LINE_HEIGHT));
    assert_eq!(h.marker_lines(), vec![(7, 3..4)]);

    // Clearing the markers removes the diamond.
    h.with(|editor, _, cx| editor.set_markers(Vec::new(), cx));
    h.frame();
    assert!(h.marker(7).is_none());
}

#[test]
fn clicking_a_marker_reports_it() {
    let mut h = open(TEXT);
    let clicked: Rc<RefCell<Vec<u64>>> = Rc::default();
    let sink = clicked.clone();
    let editor = h.editor.clone();
    let _sub = h.cx.update(|cx| {
        cx.subscribe(&editor, move |_, event: &MarkerClicked, _| {
            sink.borrow_mut().push(event.0)
        })
    });
    h.with(|editor, _, cx| editor.set_markers(vec![beta_marker(TEXT)], cx));
    h.frame();
    h.cx.update_window(h.window, |_, window, cx| {
        window.click(
            gpui_kit::ElementId::NamedInteger("code-marker".into(), 7),
            cx,
        )
    })
    .unwrap();
    assert_eq!(*clicked.borrow(), vec![7]);
}

#[test]
fn markers_on_one_line_stack_and_a_click_cycles_through_them() {
    let mut h = open(TEXT);
    let clicked: Rc<RefCell<Vec<u64>>> = Rc::default();
    let sink = clicked.clone();
    let editor = h.editor.clone();
    let _sub = h.cx.update(|cx| {
        cx.subscribe(&editor, move |_, event: &MarkerClicked, _| {
            sink.borrow_mut().push(event.0)
        })
    });
    let low = CodeMarker {
        id: 8,
        priority: 10,
        label: Some("2".into()),
        ..beta_marker(TEXT)
    };
    let high = CodeMarker {
        id: 7,
        priority: 30,
        ..beta_marker(TEXT)
    };
    h.with(move |editor, _, cx| editor.set_markers(vec![low, high], cx));
    h.frame();
    assert_eq!(
        h.cx.read(|cx| h.editor.read(cx).marker_stacks(cx)),
        vec![vec![7, 8]],
        "the higher priority first"
    );
    // One glyph: the face, with the dot of the one under it.
    assert!(h.marker(7).is_some());
    assert!(h.marker(8).is_none());
    assert!(
        h.find(gpui_kit::ElementId::NamedInteger(
            "code-marker-more".into(),
            7
        ))
        .is_some()
    );
    let click = |h: &mut Harness, id: u64| {
        h.cx.update_window(h.window, |_, window, cx| {
            window.click(
                gpui_kit::ElementId::NamedInteger("code-marker".into(), id),
                cx,
            )
        })
        .unwrap();
    };
    click(&mut h, 7);
    assert_eq!(*clicked.borrow(), vec![7]);
    // With 7's overlay open, the click goes to 8, which then shows.
    let card = h.cx.update(|cx| cx.new(|_| Card(60.)));
    h.with(move |editor, _, cx| editor.set_overlay(OverlayAnchor::Marker(7), card.into(), cx));
    h.frame();
    click(&mut h, 7);
    assert_eq!(*clicked.borrow(), vec![7, 8]);
    let card = h.cx.update(|cx| cx.new(|_| Card(60.)));
    h.with(move |editor, _, cx| editor.set_overlay(OverlayAnchor::Marker(8), card.into(), cx));
    h.frame();
    assert!(h.marker(8).is_some() && h.marker(7).is_none());
    click(&mut h, 8);
    assert_eq!(*clicked.borrow(), vec![7, 8, 7], "and around");
}

#[test]
fn the_overlay_sits_below_its_marker_or_at_the_top() {
    let mut h = open(TEXT);
    let card = h.cx.update(|cx| cx.new(|_| Card(100.)));
    let view = card.clone();
    h.with(move |editor, _, cx| {
        editor.set_markers(vec![beta_marker(TEXT)], cx);
        editor.set_overlay(OverlayAnchor::Marker(7), view.into(), cx);
    });
    h.frame();
    h.frame();
    let marker = h.marker(7).unwrap();
    let overlay = h.find("code-overlay").expect("the overlay is drawn");
    assert!(
        overlay.origin.y >= marker.bottom() && overlay.origin.y < marker.bottom() + px(20.),
        "marker {marker:?}, overlay {overlay:?}"
    );
    assert_eq!(overlay.size.height, px(100.));
    assert_eq!(
        h.cx.read(|cx| h.editor.read(cx).overlay_anchor()),
        Some(OverlayAnchor::Marker(7))
    );

    let view = card.clone();
    h.with(move |editor, _, cx| editor.set_overlay(OverlayAnchor::Top, view.into(), cx));
    h.frame();
    let top = h.find("code-overlay").unwrap();
    assert!(top.origin.y < marker.origin.y, "{top:?}");

    // Taller than the editor: below the marked lines, which the editor
    // scrolls to the top and leaves visible, its content scrolling.
    let tall = h.cx.update(|cx| cx.new(|_| Card(5000.)));
    h.with(move |editor, _, cx| editor.set_overlay(OverlayAnchor::Marker(7), tall.into(), cx));
    for _ in 0..4 {
        h.frame();
    }
    let marker = h.marker(7).expect("the marked lines stay in view");
    let overlay = h.find("code-overlay").unwrap();
    assert!(
        overlay.origin.y >= marker.bottom() && overlay.size.height < px(5000.),
        "marker {marker:?}, overlay {overlay:?}"
    );

    h.with(|editor, _, cx| editor.clear_overlay(cx));
    h.frame();
    assert!(h.find("code-overlay").is_none());
}

#[test]
fn the_ask_button_asks_about_the_selected_lines() {
    let mut h = open(TEXT);
    let asked: Rc<RefCell<Vec<AskClicked>>> = Rc::default();
    let sink = asked.clone();
    let editor = h.editor.clone();
    let _sub = h.cx.update(|cx| {
        cx.subscribe(&editor, move |_, event: &AskClicked, _| {
            sink.borrow_mut().push(event.clone())
        })
    });
    // Off until enabled.
    h.with(|editor, window, cx| {
        editor.focus(window, cx);
        editor.set_selections(&[at(TEXT, "alpha")..at(TEXT, "gamma")], cx);
    });
    h.frame();
    assert!(h.find("code-ask").is_none());

    // On the first selected line; a click asks about all of them.
    h.with(|editor, _, cx| editor.set_ask_enabled(true, cx));
    h.frame();
    h.frame();
    let line2 = h.find("code-ask").expect("the ask button").origin.y;
    // It follows the selection's first line.
    h.with(|editor, _, cx| editor.set_selections(&[at(TEXT, "beta")..at(TEXT, "beta")], cx));
    h.frame();
    let line3 = h.find("code-ask").unwrap().origin.y;
    assert_eq!(line3 - line2, px(23.));
    h.with(|editor, _, cx| editor.set_selections(&[at(TEXT, "alpha")..at(TEXT, "gamma")], cx));
    h.frame();
    h.cx.update_window(h.window, |_, window, cx| window.click("code-ask", cx))
        .unwrap();
    let clicked = |lines: Range<usize>, alt: bool| AskClicked { lines, alt };
    assert_eq!(*asked.borrow(), vec![clicked(1..4, false)]);
    // Alt-click: the owner's second action (#311).
    h.cx.update_window(h.window, |_, window, cx| {
        let alt = gpui_kit::Modifiers {
            alt: true,
            ..Default::default()
        };
        window.click_with_modifiers("code-ask", alt, cx)
    })
    .unwrap();
    assert_eq!(asked.borrow().last(), Some(&clicked(1..4, true)));
    assert_eq!(h.cx.read(|cx| h.editor.read(cx).selected_lines(cx)), 1..4);

    // An overlay at those lines hides it, and sits below them.
    let card = h.cx.update(|cx| cx.new(|_| Card(100.)));
    h.with(move |editor, _, cx| {
        editor.set_overlay(OverlayAnchor::Lines { start: 1, end: 4 }, card.into(), cx)
    });
    h.frame();
    h.frame();
    assert!(h.find("code-ask").is_none());
    let overlay = h.find("code-overlay").unwrap();
    assert!(
        overlay.origin.y >= line2 + px(3. * 23.),
        "{overlay:?} below line 4"
    );
}

#[test]
fn a_tracked_overlay_follows_edits_above_and_inside_its_lines() {
    let mut h = open(TEXT);
    let card = h.cx.update(|cx| cx.new(|_| Card(60.)));
    // `let beta` and `let gamma`.
    h.with(move |editor, _, cx| {
        editor.set_overlay(OverlayAnchor::Tracked { start: 2, end: 4 }, card.into(), cx)
    });
    h.frame();
    let anchor = |h: &mut Harness| h.cx.read(|cx| h.editor.read(cx).overlay_anchor());
    let before = h.find("code-overlay").unwrap().origin.y;

    // A line typed above moves it down a line.
    h.with(|editor, _, cx| editor.set_selections(&[0..0], cx));
    h.type_text("// The entry point.\n");
    assert_eq!(
        anchor(&mut h),
        Some(OverlayAnchor::Tracked { start: 3, end: 5 })
    );
    h.frame();
    let after = h.find("code-overlay").unwrap().origin.y;
    assert_eq!(after - before, px(23.), "it moved with its lines");

    // An agent's edit above, then one inside (a line added to them).
    let text = h.text();
    h.remote(&[(0..at(&text, "fn main"), "")]);
    assert_eq!(
        anchor(&mut h),
        Some(OverlayAnchor::Tracked { start: 2, end: 4 })
    );
    let text = h.text();
    let inside = at(&text, "    let gamma");
    h.remote(&[(inside..inside, "    let delta = 4;\n")]);
    assert_eq!(
        anchor(&mut h),
        Some(OverlayAnchor::Tracked { start: 2, end: 5 })
    );

    // A fixed one stays on its line numbers.
    let card = h.cx.update(|cx| cx.new(|_| Card(60.)));
    h.with(move |editor, _, cx| {
        editor.set_overlay(OverlayAnchor::Lines { start: 2, end: 4 }, card.into(), cx)
    });
    h.remote(&[(0..0, "\n")]);
    assert_eq!(
        anchor(&mut h),
        Some(OverlayAnchor::Lines { start: 2, end: 4 })
    );
    h.with(|editor, _, cx| editor.clear_overlay(cx));
    assert_eq!(anchor(&mut h), None);
}

#[test]
fn the_ask_button_is_a_visible_chip_on_the_selection() {
    let mut h = open(TEXT);
    h.with(|editor, window, cx| {
        editor.set_ask_enabled(true, cx);
        editor.focus(window, cx);
        editor.set_selections(&[at(TEXT, "beta")..at(TEXT, "gamma")], cx);
    });
    h.frame();
    h.frame();
    // A full-line-tall hit area around a filled chip.
    let hit = h.find("code-ask").expect("the ask button");
    let chip = h.find("code-ask-chip").expect("its chip");
    assert!(
        hit.size.width >= px(20.) && hit.size.height >= px(20.),
        "{hit:?}"
    );
    assert!(
        chip.size.width >= px(18.) && chip.size.height >= px(18.),
        "{chip:?}"
    );
}

#[test]
fn the_ask_button_has_the_owners_tooltip() {
    let mut h = open(TEXT);
    let hover = |h: &mut Harness| {
        h.cx.update_window(h.window, |_, window, cx| window.hover("code-ask", cx))
            .unwrap();
        h.cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        h.frame();
    };
    // None by default.
    h.with(|editor, _, cx| editor.set_ask_enabled(true, cx));
    h.frame();
    assert!(h.find("code-ask").is_some());
    hover(&mut h);
    assert!(h.find("tooltip").is_none());

    h.with(|editor, _, cx| editor.set_ask_tip(Some("Ask an agent".into()), cx));
    // Off the button and back on it.
    h.cx.update_window(h.window, |_, window, cx| window.hover("input-state", cx))
        .unwrap();
    h.frame();
    hover(&mut h);
    assert!(h.find("tooltip").is_some(), "the tooltip shows on hover");
    assert_eq!(
        h.cx.read(|cx| h.editor.read(cx).ask_tip().cloned()),
        Some("Ask an agent".into())
    );
}

gpui_kit::actions!(editor_tests, [OwnerAction]);

#[test]
fn the_menu_has_the_clipboard_then_the_owners_items() {
    let labels = |entries: Vec<MenuEntry>| -> Vec<Option<(String, bool)>> {
        entries
            .into_iter()
            .map(|e| e.map(|(label, enabled, _)| (label.to_string(), enabled)))
            .collect()
    };
    let own = |l: &str, on: bool| Some((l.to_owned(), on));
    assert_eq!(
        labels(menu_entries(false, true, &[])),
        [
            own("Cut", true),
            own("Copy", true),
            own("Paste", true),
            None,
            own("Select All", true)
        ]
    );
    let extra = [MenuItem::new("Toggle blame", OwnerAction)];
    // Read-only and nothing selected: no cutting, copying or pasting, but
    // the owner's items work.
    assert_eq!(
        labels(menu_entries(true, false, &extra)),
        [
            own("Cut", false),
            own("Copy", false),
            own("Paste", false),
            None,
            own("Select All", true),
            None,
            own("Toggle blame", true),
        ]
    );
    let entries = menu_entries(true, false, &extra);
    let (_, _, action) = entries.last().unwrap().as_ref().unwrap();
    assert!(action.partial_eq(&OwnerAction));
}

/// Ctrl/Cmd+hover underlines a word (no request), and a click there asks
/// the owner to navigate from the clicked offset (#451).
#[test]
fn a_secondary_click_on_a_word_requests_navigation_there() {
    use gpui_kit::{Modifiers, VisualTestContext};
    let mut h = open(TEXT);
    let asked: Rc<RefCell<Vec<usize>>> = Rc::default();
    let sink = asked.clone();
    let editor = h.editor.clone();
    let _sub = h.cx.update(|cx| {
        cx.subscribe(&editor, move |_, e: &NavigateRequested, _| {
            sink.borrow_mut().push(e.offset)
        })
    });
    let beta = span(TEXT, "beta");
    let point =
        h.cx.read(|cx| h.editor.read(cx).bounds_of(beta.clone(), cx))
            .expect("beta is on screen")
            .center();

    // Off: a secondary click only moves the cursor.
    let secondary = h.cx.update(|cx| Modifiers::secondary_key(cx));
    let mut vcx = VisualTestContext::from_window(h.window, &h.cx);
    vcx.simulate_mouse_move(point, None, secondary);
    vcx.simulate_click(point, secondary);
    h.frame();
    assert!(asked.borrow().is_empty());

    h.with(|editor, _, cx| editor.set_navigation(true, cx));
    // A plain click does not navigate.
    vcx.simulate_mouse_move(point, None, Modifiers::none());
    vcx.simulate_click(point, Modifiers::none());
    h.frame();
    assert!(asked.borrow().is_empty());

    vcx.simulate_mouse_move(point, None, secondary);
    h.frame();
    vcx.simulate_click(point, secondary);
    h.frame();
    let asked = asked.borrow().clone();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(beta.contains(&asked[0]), "{asked:?} in {beta:?}");
}

/// A click on the right half of a word's last letter is on the word (#964):
/// the pointer there maps to the offset after it, the `(` or space that
/// follows. Armed by a hover or not, the click follows the word.
#[test]
fn a_secondary_click_on_a_words_last_letter_requests_navigation() {
    use gpui_kit::{Modifiers, VisualTestContext, point, px};
    let mut h = open(TEXT);
    let asked: Rc<RefCell<Vec<usize>>> = Rc::default();
    let sink = asked.clone();
    let editor = h.editor.clone();
    let _sub = h.cx.update(|cx| {
        cx.subscribe(&editor, move |_, e: &NavigateRequested, _| {
            sink.borrow_mut().push(e.offset)
        })
    });
    h.with(|editor, _, cx| editor.set_navigation(true, cx));
    let secondary = h.cx.update(|cx| Modifiers::secondary_key(cx));
    // Just inside the right edge of `word`'s last letter.
    let last_letter = |h: &mut Harness, word: &str| {
        let range = span(TEXT, word);
        let bounds =
            h.cx.read(|cx| h.editor.read(cx).bounds_of(range.end - 1..range.end, cx))
                .expect("on screen");
        let at = point(bounds.right() - px(1.), bounds.center().y);
        (range, at)
    };
    let mut vcx = VisualTestContext::from_window(h.window, &h.cx);

    // `main(`: armed by a modifier-held move.
    let (main, at) = last_letter(&mut h, "main");
    vcx.simulate_mouse_move(at, None, secondary);
    h.frame();
    vcx.simulate_click(at, secondary);
    h.frame();
    assert_eq!(asked.borrow().len(), 1, "{:?}", asked.borrow());
    assert!(
        main.contains(&asked.borrow()[0]),
        "{:?} in {main:?}",
        asked.borrow()
    );
    vcx.simulate_modifiers_change(Modifiers::none());
    h.frame();

    // `beta =`: no hover armed it.
    let (beta, at) = last_letter(&mut h, "beta");
    vcx.simulate_click(at, secondary);
    h.frame();
    assert_eq!(asked.borrow().len(), 2, "{:?}", asked.borrow());
    assert!(
        beta.contains(&asked.borrow()[1]),
        "{:?} in {beta:?}",
        asked.borrow()
    );
}

/// A navigation click starts no drag (#1036): the pointer moving before the
/// button is released selects nothing.
#[test]
fn a_secondary_click_that_moves_before_the_release_selects_nothing() {
    use gpui_kit::{Modifiers, MouseButton, VisualTestContext};
    let mut h = open(TEXT);
    h.with(|editor, _, cx| editor.set_navigation(true, cx));
    let secondary = h.cx.update(|cx| Modifiers::secondary_key(cx));
    let center = |h: &mut Harness, word: &str| {
        h.cx.read(|cx| h.editor.read(cx).bounds_of(span(TEXT, word), cx))
            .expect("on screen")
            .center()
    };
    let (beta, gamma) = (center(&mut h, "beta"), center(&mut h, "gamma"));
    h.with(|editor, _, cx| editor.set_selections(&[0..0], cx));
    let mut vcx = VisualTestContext::from_window(h.window, &h.cx);
    vcx.simulate_mouse_move(beta, None, secondary);
    h.frame();
    vcx.simulate_mouse_down(beta, MouseButton::Left, secondary);
    vcx.simulate_mouse_move(gamma, MouseButton::Left, secondary);
    vcx.simulate_mouse_up(gamma, MouseButton::Left, secondary);
    h.frame();
    let selections = h.cx.read(|cx| h.editor.read(cx).selections(cx));
    assert_eq!(selections, vec![0..0]);
}

/// A hand rests the pointer on the word, then holds the modifier and clicks
/// without moving (#785): that navigates too, and the modifier alone shows
/// the link. A modifier click no hover armed at all navigates as well; one
/// off any word doesn't.
#[test]
fn a_secondary_click_without_moving_requests_navigation() {
    use gpui_kit::{Modifiers, VisualTestContext};
    let mut h = open(TEXT);
    let asked: Rc<RefCell<Vec<usize>>> = Rc::default();
    let sink = asked.clone();
    let editor = h.editor.clone();
    let _sub = h.cx.update(|cx| {
        cx.subscribe(&editor, move |_, e: &NavigateRequested, _| {
            sink.borrow_mut().push(e.offset)
        })
    });
    h.with(|editor, _, cx| editor.set_navigation(true, cx));
    let secondary = h.cx.update(|cx| Modifiers::secondary_key(cx));
    let point_of = |h: &mut Harness, word: &str| {
        let range = span(TEXT, word);
        let point =
            h.cx.read(|cx| h.editor.read(cx).bounds_of(range.clone(), cx))
                .expect("on screen")
                .center();
        (range, point)
    };
    let mut vcx = VisualTestContext::from_window(h.window, &h.cx);

    // Rest on `beta`, then the modifier goes down: the link is armed, and
    // the click follows it.
    let (beta, point) = point_of(&mut h, "beta");
    vcx.simulate_mouse_move(point, None, Modifiers::none());
    h.frame();
    vcx.simulate_modifiers_change(secondary);
    h.frame();
    vcx.simulate_click(point, secondary);
    h.frame();
    assert_eq!(asked.borrow().len(), 1, "{:?}", asked.borrow());
    assert!(beta.contains(&asked.borrow()[0]));
    vcx.simulate_modifiers_change(Modifiers::none());
    h.frame();

    // No hover and no modifier event before the click (the window got the
    // modifier while unfocused): the click itself asks.
    let (gamma, point) = point_of(&mut h, "gamma");
    vcx.simulate_click(point, secondary);
    h.frame();
    assert_eq!(asked.borrow().len(), 2, "{:?}", asked.borrow());
    assert!(gamma.contains(&asked.borrow()[1]));

    // Off any word (on `=`): nothing to follow, and the click places the
    // cursor as a plain one does.
    let (eq, point) = point_of(&mut h, "=");
    vcx.simulate_click(point, secondary);
    h.frame();
    assert_eq!(asked.borrow().len(), 2, "{:?}", asked.borrow());
    let cursor = h.cx.read(|cx| h.editor.read(cx).selections(cx)[0].start);
    assert!(
        (eq.start..=eq.end).contains(&cursor),
        "{cursor} near {eq:?}"
    );
}
