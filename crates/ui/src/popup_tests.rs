// SPDX-License-Identifier: Apache-2.0

//! A popup fits a small window, scrolls inside, and keeps the wheel (#597).

use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Point, Render, ScrollDelta, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, TestAppContext, TestSupportExt as _, Window,
    WindowBounds, WindowOptions, deferred, div, point, px, size,
};

use gpui_kit::test::TestWindowExt as _;

use crate::{
    Appearance,
    popup::{below, dropdown, popup, room},
};

/// A page that scrolls, with one popup opened over it.
struct Page {
    behind: ScrollHandle,
    popup_rows: usize,
    top: f32,
    used: f32,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = (0..self.popup_rows).map(|i| {
            div()
                .id(("popup-row", i))
                .test_support()
                .h(px(28.))
                .flex_none()
                .child(format!("row {i}"))
        });
        let card = popup("popup-card", cx)
            .test_support()
            .max_h(room(self.used, cx).unwrap())
            .w(px(240.))
            .children(rows);
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("behind")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.behind)
                    .child(div().h(px(5000.)).child("the page")),
            )
            .child(deferred(
                div()
                    .absolute()
                    .left(px(100.))
                    .top(px(self.top))
                    .child(card),
            ))
    }
}

fn open(rows: usize, top: f32, used: f32) -> (TestAppContext, AnyWindowHandle, Entity<Page>) {
    let cx = TestAppContext::single();
    let (window, page) = cx.update(|cx| {
        crate::init(Appearance::Dark, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(800.), px(500.)),
            })),
            ..Default::default()
        };
        crate::open_window(options, cx, |_, cx| {
            cx.new(|_| Page {
                behind: ScrollHandle::new(),
                popup_rows: rows,
                top,
                used,
            })
        })
        .expect("window")
    });
    (cx, window, page)
}

fn frame(cx: &mut TestAppContext, window: AnyWindowHandle) {
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }
}

fn wheel(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str, dy: f32) {
    cx.update_window(window, |_, window, cx| {
        window.scroll(id, ScrollDelta::Pixels(point(px(0.), px(dy))), cx)
    })
    .unwrap();
    frame(cx, window);
}

#[test]
fn a_tall_popup_fits_a_small_window_and_scrolls_inside() {
    // Hung 36 px down (a top-bar menu), then 120 px from the bottom.
    for (top, used) in [(36., 36.), (8., 120.)] {
        let (mut cx, window, _) = open(60, top, used);
        frame(&mut cx, window);
        cx.update_window(window, |_, window, _| {
            let card = window.find("popup-card").bounds();
            assert!(card.top() >= px(0.), "{card:?}");
            assert!(card.bottom() <= px(500. - 8.), "{card:?}");
        })
        .unwrap();
        wheel(&mut cx, window, "popup-card", -100_000.);
        cx.update_window(window, |_, window, _| {
            let card = window.find("popup-card").bounds();
            let last = window.find(("popup-row", 59usize)).bounds();
            assert!(
                last.bottom() <= card.bottom() + px(1.) && last.top() >= card.top(),
                "the last row is reachable: {last:?} in {card:?}"
            );
        })
        .unwrap();
    }
}

#[test]
fn the_wheel_over_a_popup_does_not_scroll_what_is_behind_it() {
    let (mut cx, window, page) = open(60, 36., 36.);
    frame(&mut cx, window);
    wheel(&mut cx, window, "popup-card", -100_000.);
    // Scrolled to its end, more wheel still stays in the popup.
    wheel(&mut cx, window, "popup-card", -100_000.);
    assert_eq!(cx.read(|cx| page.read(cx).behind.offset().y), px(0.));
}

#[test]
fn a_short_popup_still_keeps_the_wheel() {
    let (mut cx, window, page) = open(2, 36., 36.);
    frame(&mut cx, window);
    wheel(&mut cx, window, "popup-card", -300.);
    assert_eq!(cx.read(|cx| page.read(cx).behind.offset().y), px(0.));
}

#[test]
fn the_wheel_beside_a_popup_still_scrolls_the_page() {
    let (mut cx, window, page) = open(60, 36., 36.);
    frame(&mut cx, window);
    wheel(&mut cx, window, "behind", -200.);
    assert!(cx.read(|cx| page.read(cx).behind.offset().y) < px(0.));
}

/// A pane that scrolls, with a [`dropdown`] open inside it: a list that
/// scrolls on its own.
struct Pane {
    pane: ScrollHandle,
    list: ScrollHandle,
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = (0..40usize).map(|i| {
            div()
                .id(("dropdown-row", i))
                .h(px(24.))
                .flex_none()
                .child(format!("branch {i}"))
        });
        div()
            .id("pane")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.pane)
            .child(div().id("above").test_support().h(px(100.)).child("above"))
            .child(
                div().relative().w(px(240.)).h(px(28.)).child(below(
                    dropdown("dropdown-card", cx).test_support().child(
                        div()
                            .id("dropdown-list")
                            .test_support()
                            .flex()
                            .flex_col()
                            .max_h(px(180.))
                            .overflow_y_scroll()
                            .track_scroll(&self.list)
                            .children(rows),
                    ),
                )),
            )
            .child(div().id("under").test_support().h(px(5000.)).child("under"))
    }
}

fn open_pane() -> (TestAppContext, AnyWindowHandle, Entity<Pane>) {
    let cx = TestAppContext::single();
    let (window, pane) = cx.update(|cx| {
        crate::init(Appearance::Dark, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(800.), px(500.)),
            })),
            ..Default::default()
        };
        crate::open_window(options, cx, |_, cx| {
            cx.new(|_| Pane {
                pane: ScrollHandle::new(),
                list: ScrollHandle::new(),
            })
        })
        .expect("window")
    });
    (cx, window, pane)
}

#[test]
fn the_wheel_over_a_dropdown_scrolls_its_list_and_not_the_pane() {
    let (mut cx, window, pane) = open_pane();
    frame(&mut cx, window);
    wheel(&mut cx, window, "dropdown-list", -200.);
    let (list, behind) = cx.read(|cx| {
        let pane = pane.read(cx);
        (pane.list.offset().y, pane.pane.offset().y)
    });
    assert!(list < px(0.), "the list scrolls: {list:?}");
    assert_eq!(behind, px(0.));
    // At the list's end, more wheel still stays in the dropdown.
    wheel(&mut cx, window, "dropdown-list", -100_000.);
    wheel(&mut cx, window, "dropdown-list", -100_000.);
    assert_eq!(cx.read(|cx| pane.read(cx).pane.offset().y), px(0.));
    // Beside it, the pane scrolls.
    wheel(&mut cx, window, "above", -200.);
    assert!(cx.read(|cx| pane.read(cx).pane.offset().y) < px(0.));
}

#[test]
fn a_dropdown_hangs_over_what_follows_its_button() {
    // #889: under its 28 px button, over the content after it, which stays
    // where it was.
    let (mut cx, window, _) = open_pane();
    frame(&mut cx, window);
    cx.update_window(window, |_, window, _| {
        let card = window.find("dropdown-card").bounds();
        let under = window.find("under").bounds();
        assert_eq!(under.origin.y, px(128.), "nothing moved down");
        assert_eq!(card.origin.y, px(132.), "4 px under the button");
        assert_eq!(card.size.width, px(240.), "as wide as its anchor");
        assert!(card.bottom() > under.origin.y, "over what follows");
    })
    .unwrap();
}
