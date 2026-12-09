// SPDX-License-Identifier: Apache-2.0

//! Copy on select (#1148) for selectable text (the chat and diff share this
//! window selection), and for a text field, which is left out.

use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ClipboardItem, Context, Entity, IntoElement,
    Modifiers, MouseButton, ParentElement as _, Point, Render, Styled as _, TestAppContext,
    VisualTestContext, Window, WindowBounds, WindowOptions, div, point, px, size,
};

use crate::{Appearance, copy_on_select, text};

struct Page;

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p(px(20.))
            .child(text::markdown("selectable", "Hello selectable world"))
    }
}

fn open(on: bool) -> (TestAppContext, AnyWindowHandle, Entity<Page>) {
    let cx = TestAppContext::single();
    let (window, page) = cx.update(|cx| {
        crate::init(Appearance::Dark, cx);
        copy_on_select::set_enabled(on, cx);
        cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(600.), px(200.)),
            })),
            ..Default::default()
        };
        crate::open_window(options, cx, |_, cx| cx.new(|_| Page)).expect("open window")
    });
    (cx, window, page)
}

/// Drag across the text (`far`) or press and release in place, and read the
/// clipboard.
fn clipboard_after(on: bool, far: bool) -> Option<String> {
    let (cx, window, _page) = open(on);
    let mut vcx = VisualTestContext::from_window(window, &cx);
    vcx.run_until_parked();
    let start = point(px(21.), px(30.));
    let end = if far { point(px(80.), px(30.)) } else { start };
    vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    cx.read(copy_on_select::clipboard_text)
}

#[test]
fn selecting_text_copies_it_when_on() {
    let copied = clipboard_after(true, true).expect("a clipboard text");
    assert_ne!(copied, "before");
    assert!(
        "Hello selectable world".contains(copied.trim()) && !copied.trim().is_empty(),
        "{copied:?}"
    );
}

#[test]
fn selecting_text_copies_nothing_when_off() {
    assert_eq!(clipboard_after(false, true).as_deref(), Some("before"));
}

#[test]
fn a_click_without_a_selection_leaves_the_clipboard_alone() {
    assert_eq!(clipboard_after(true, false).as_deref(), Some("before"));
}
