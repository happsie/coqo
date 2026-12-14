// SPDX-License-Identifier: Apache-2.0

//! The shared controls keep their token sizes wherever a surface puts them
//! (#1210): a row in an overflowing list never shrinks, a long label never
//! wraps, and a key cap or a chip never outgrows the control it sits in.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, ElementId, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Point, Render, StatefulInteractiveElement as _,
    Styled as _, TestAppContext, Window, WindowBounds, WindowOptions, div, px, size,
};

use crate::Appearance;
use crate::theme::ActiveTokens as _;
use crate::widgets::{
    ButtonKind, ButtonSize, TestSupportExt as _, button_frame_sized, chip, field_frame, kbd,
    list_row, list_row_lg, menu_item, pill, truncated_label,
};

/// A label long enough to wrap many times in any row it is given.
const LONG: &str = "A chat title long enough to wrap many times over in a narrow \
    list: the user's own words, a file path such as crates/coqo/src/chat/tab/composer.rs \
    and a branch name such as issue-1210-the-thin-scale-matches-the-boards";

/// How many rows of each kind the list holds: far more than fit.
const ROWS: usize = 40;

/// A narrow, short list that scrolls: menu rows, list rows and tall list
/// rows, each with a long label, in a column that can shrink its children.
struct List;

impl Render for List {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let menu = (0..ROWS).map(|i| {
            menu_item(("menu", i), cx)
                .test_support()
                .child(truncated_label(("menu-label", i), LONG))
        });
        let rows = (0..ROWS).map(|i| list_row(("row", i), cx).test_support().child(LONG));
        let tall = (0..ROWS).map(|i| {
            list_row_lg(("tall", i), cx)
                .test_support()
                .child(truncated_label(("tall-label", i), LONG))
        });
        div().size_full().child(
            div()
                .id("list")
                .flex()
                .flex_col()
                .w(px(160.))
                .h(px(300.))
                .overflow_y_scroll()
                .children(menu)
                .children(rows)
                .children(tall),
        )
    }
}

fn open<V: Render + 'static>(
    view: impl FnOnce() -> V + 'static,
) -> (TestAppContext, AnyWindowHandle) {
    let cx = TestAppContext::single();
    let (window, _) = cx.update(|cx| {
        crate::init(Appearance::Dark, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(800.), px(600.)),
            })),
            ..Default::default()
        };
        crate::open_window(options, cx, |_, cx| cx.new(|_| view())).expect("window")
    });
    cx.run_until_parked();
    (cx, window)
}

/// The laid-out bounds of every element with `id` that was drawn.
fn bounds_of(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    ids: impl IntoIterator<Item = ElementId>,
) -> Vec<(ElementId, Bounds<Pixels>)> {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        ids.into_iter()
            .filter_map(|id| window.try_find(id.clone()).map(|e| (id, e.bounds())))
            .collect()
    })
    .unwrap()
}

#[test]
fn rows_keep_their_height_in_an_overflowing_list() {
    let (mut cx, window) = open(|| List);
    let m = cx.update(|cx| cx.tokens().metrics.clone());
    for (kind, height) in [
        ("menu", m.menu_row_height),
        ("row", m.row_height),
        ("tall", m.row_height_lg),
    ] {
        let found = bounds_of(
            &mut cx,
            window,
            (0..ROWS).map(|i| ElementId::from((kind, i))),
        );
        assert!(
            !found.is_empty(),
            "the list draws its first {kind} rows at least"
        );
        for (id, b) in &found {
            assert_eq!(
                b.size.height, height,
                "{id:?} keeps its token height in an overflowing list: {b:?}"
            );
        }
        // Each row starts where the one before it ends: none overlap.
        for pair in found.windows(2) {
            assert!(
                pair[1].1.origin.y >= pair[0].1.origin.y + height,
                "{:?} starts under {:?}",
                pair[1].0,
                pair[0].0
            );
        }
    }
}

/// A field and a compact control, each holding a key cap and a chip.
struct Holders;

impl Render for Holders {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = field_frame(cx)
            .id("field")
            .test_support()
            .w(px(220.))
            .gap(px(6.))
            .child("Search")
            .child(kbd("Ctrl K", cx).id("field-kbd").test_support())
            .child(
                chip("draft", crate::theme::Rgb(0x8fbf9f), cx)
                    .id("field-chip")
                    .test_support(),
            );
        let compact = button_frame_sized(ButtonKind::Raised, ButtonSize::Compact, cx)
            .id("compact")
            .test_support()
            .child("Review")
            .child(kbd("Ctrl Shift R", cx).id("compact-kbd").test_support())
            .child(
                chip("3 files", crate::theme::Rgb(0x8fbf9f), cx)
                    .id("compact-chip")
                    .test_support(),
            );
        let small = button_frame_sized(ButtonKind::Quiet, ButtonSize::Small, cx)
            .id("small")
            .test_support()
            .child(kbd("Esc", cx).id("small-kbd").test_support());
        let pill = pill("pill", LONG, true, cx).test_support();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w(px(200.))
            .child(field)
            .child(compact)
            .child(small)
            .child(pill)
    }
}

#[test]
fn a_key_cap_and_a_chip_fit_inside_their_control() {
    let (mut cx, window) = open(|| Holders);
    let m = cx.update(|cx| cx.tokens().metrics.clone());
    let ids = [
        "field",
        "field-kbd",
        "field-chip",
        "compact",
        "compact-kbd",
        "compact-chip",
        "small",
        "small-kbd",
        "pill",
    ];
    let found: std::collections::HashMap<String, Bounds<Pixels>> =
        bounds_of(&mut cx, window, ids.iter().map(|id| ElementId::from(*id)))
            .into_iter()
            .map(|(id, b)| (id.to_string(), b))
            .collect();
    let b = |id: &str| *found.get(id).unwrap_or_else(|| panic!("{id} drawn"));

    assert_eq!(b("field").size.height, m.field_height);
    // A field and the button beside it are one height, as the boards draw
    // them (#1223).
    assert_eq!(m.field_height, m.control_height);
    assert_eq!(b("compact").size.height, m.control_height_compact);
    assert_eq!(b("small").size.height, m.control_height_sm);
    for (holder, child) in [
        ("field", "field-kbd"),
        ("field", "field-chip"),
        ("compact", "compact-kbd"),
        ("compact", "compact-chip"),
        ("small", "small-kbd"),
    ] {
        let (outer, inner) = (b(holder), b(child));
        // Inside the 1 px border on both sides.
        assert!(
            inner.origin.y >= outer.origin.y + px(1.) && inner.bottom() <= outer.bottom() - px(1.),
            "{child} {inner:?} fits inside {holder} {outer:?}"
        );
    }
    assert!(
        b("field-kbd").size.height <= px(18.),
        "{:?}",
        b("field-kbd")
    );
    assert!(
        b("field-chip").size.height <= px(18.),
        "{:?}",
        b("field-chip")
    );

    // A pill with a long label stays one control high and truncates.
    let pill = b("pill");
    assert_eq!(pill.size.height, m.control_height_compact, "{pill:?}");
    assert!(pill.size.width <= px(200.), "{pill:?}");
}

/// Buttons of every kind side by side at each size, with labels of
/// different lengths (approve / dismiss / allow once / deny ...).
struct Group;

impl Render for Group {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = [
            ("normal", ButtonSize::Normal),
            ("compact", ButtonSize::Compact),
            ("small", ButtonSize::Small),
        ]
        .into_iter()
        .map(|(name, size)| {
            let kinds = [
                ButtonKind::Primary,
                ButtonKind::Raised,
                ButtonKind::Quiet,
                ButtonKind::Ghost,
            ];
            let labels = ["Approve", "Dismiss", "Allow once", "Deny"];
            div().flex().items_center().gap(px(6.)).children(
                kinds
                    .into_iter()
                    .zip(labels)
                    .enumerate()
                    .map(|(i, (kind, label))| {
                        button_frame_sized(kind, size, cx)
                            .id(ElementId::from((name, i)))
                            .test_support()
                            .child(label)
                    }),
            )
        });
        div().flex().flex_col().gap(px(8.)).children(rows)
    }
}

#[test]
fn buttons_side_by_side_share_one_height_whatever_their_kind() {
    let (mut cx, window) = open(|| Group);
    let m = cx.update(|cx| cx.tokens().metrics.clone());
    for (name, height) in [
        ("normal", m.control_height),
        ("compact", m.control_height_compact),
        ("small", m.control_height_sm),
    ] {
        let found = bounds_of(
            &mut cx,
            window,
            (0..4usize).map(|i| ElementId::from((name, i))),
        );
        assert_eq!(found.len(), 4, "a {name} group draws all four buttons");
        for (id, b) in &found {
            assert_eq!(b.size.height, height, "{id:?} is the {name} height: {b:?}");
        }
        let top = found[0].1.origin.y;
        assert!(
            found.iter().all(|(_, b)| b.origin.y == top),
            "{name} buttons line up"
        );
    }
}
