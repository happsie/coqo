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
    popup::{popup, room},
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
