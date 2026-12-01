// SPDX-License-Identifier: Apache-2.0

//! The tab strip scrolls when tabs overflow and keeps the active tab in view.

use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, Entity, IntoElement, Pixels, Point, Render,
    SharedString, TestAppContext, Window, WindowBounds, WindowOptions, div, point, px, size,
};

use super::*;
use crate::Appearance;

pub(super) struct Plain(pub(super) SharedString);

impl Render for Plain {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl TabItem for Plain {
    fn kind(&self) -> SharedString {
        "plain".into()
    }
    fn title(&self, _: &gpui_kit::App) -> SharedString {
        self.0.clone()
    }
}

pub(super) fn open() -> (TestAppContext, AnyWindowHandle, Entity<Dock>) {
    let cx = TestAppContext::single();
    let (window, dock) = cx.update(|cx| {
        crate::init(Appearance::Dark, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(400.), px(300.)),
            })),
            ..Default::default()
        };
        crate::open_window(options, cx, |_, cx| cx.new(Dock::new)).expect("open window")
    });
    (cx, window, dock)
}

pub(super) fn redraw(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(window, |_, window, _| window.refresh())
        .ok();
    cx.run_until_parked();
}

/// Whether tab `ix` sits fully inside the strip's viewport at its current scroll.
fn in_view(cx: &TestAppContext, dock: &Entity<Dock>, ix: usize) -> bool {
    cx.read(|cx| {
        let dock = dock.read(cx);
        let handle = dock
            .tab_scroll_for_tests(dock.active_group_for_tests())
            .expect("strip rendered");
        let (view, item, off) = (
            handle.bounds(),
            handle.bounds_for_item(ix).expect("tab laid out"),
            handle.offset(),
        );
        item.left() + off.x >= view.left() - px(0.5)
            && item.right() + off.x <= view.right() + px(0.5)
    })
}

#[test]
fn many_tabs_scroll_and_the_active_tab_stays_in_view() {
    let (mut cx, window, dock) = open();
    let mut ids = Vec::new();
    for n in 0..40 {
        let tab = AnyTab::new(cx.new(|_| Plain(format!("a-fairly-long-tab-title-{n}.rs").into())));
        let id = window
            .update(&mut cx, |_, window, app| {
                dock.update(app, |d, cx| d.open_tab(tab, window, cx))
            })
            .expect("open tab");
        ids.push(id);
        redraw(&mut cx, window);
    }
    let handle = cx.read(|cx| {
        let d = dock.read(cx);
        d.tab_scroll_for_tests(d.active_group_for_tests()).unwrap()
    });
    let max: Pixels = handle.max_offset().x;
    assert!(max > px(1000.), "the strip overflows, max {max:?}");

    assert!(in_view(&cx, &dock, 39), "newest tab in view");
    assert!(!in_view(&cx, &dock, 0), "first tab is scrolled out");

    let first = ids[0];
    window
        .update(&mut cx, |_, window, app| {
            dock.update(app, |d, cx| d.activate_tab(first, window, cx))
        })
        .expect("activate");
    redraw(&mut cx, window);
    assert!(in_view(&cx, &dock, 0), "activated first tab in view");

    handle.set_offset(point(-max, px(0.)));
    assert!(in_view(&cx, &dock, 39), "last tab reachable at the end");
}
