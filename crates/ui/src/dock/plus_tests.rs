// SPDX-License-Identifier: Apache-2.0

//! The plus button on every group's tab strip and its menu (#1311).

use std::rc::Rc;

use gpui_kit::{AppContext as _, ElementId, Entity, TestAppContext, test::TestWindowExt as _};

use super::scroll_tests::{Plain, open, redraw};
use super::*;
use crate::widgets::Icon;

fn click(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle, id: impl Into<ElementId>) {
    let id = id.into();
    cx.update_window(window, |_, window, cx| window.click(id, cx))
        .expect("click");
    redraw(cx, window);
}

fn entries() -> Vec<NewTabEntry> {
    ["chat", "terminal", "scratch"]
        .into_iter()
        .map(|id| NewTabEntry {
            id,
            label: format!("New {id}").into(),
            icon: Icon::Plus,
            run: Rc::new(move |window, cx| {
                // Like the real actions: open into the dock's active group.
                let dock = cx.global::<TestDock>().0.clone();
                let tab = AnyTab::new(cx.new(|_| Plain(id.into())));
                dock.update(cx, |d, cx| d.open_tab(tab, window, cx));
            }),
        })
        .collect()
}

struct TestDock(Entity<Dock>);
impl gpui_kit::Global for TestDock {}

#[test]
fn each_group_has_a_plus_whose_menu_opens_a_tab_in_that_group() {
    let (mut cx, window, dock) = open();
    cx.update(|cx| cx.set_global(TestDock(dock.clone())));
    window
        .update(&mut cx, |_, window, app| {
            dock.update(app, |d, cx| {
                d.set_new_tab_menu(entries());
                d.set_new_tab(|_, cx| AnyTab::new(cx.new(|_| Plain("new".into()))));
                let tab = AnyTab::new(cx.new(|_| Plain("a".into())));
                d.open_tab(tab, window, cx);
                d.split(Edge::Right, window, cx);
            })
        })
        .expect("setup");
    redraw(&mut cx, window);
    let groups: Vec<NodeId> =
        cx.read(|cx| dock.read(cx).tree().groups().iter().map(|g| g.id).collect());
    assert_eq!(groups.len(), 2);

    // The plus sits after the group's tabs, inside its strip.
    cx.update_window(window, |_, window, _| {
        for g in &groups {
            let strip = window.find(("tab-strip", g.0)).bounds();
            let tabs = window.find(("tab-scroll", g.0)).bounds();
            let plus = window.find(("new-tab", g.0)).bounds();
            assert!(strip.contains(&plus.center()), "plus is on the strip");
            assert!(
                plus.left() >= tabs.right() - gpui_kit::px(0.5),
                "after the tabs"
            );
        }
    })
    .expect("window");

    // The first group's menu lists the three; a row opens its tab there.
    let first = groups[0];
    click(&mut cx, window, ("new-tab", first.0));
    cx.update_window(window, |_, window, _| {
        for id in ["chat", "terminal", "scratch"] {
            assert!(
                window.try_find(format!("new-tab-{id}")).is_some(),
                "row {id}"
            );
        }
    })
    .expect("window");
    click(&mut cx, window, "new-tab-terminal");
    let (active_group, titles) = cx.read(|cx| {
        let d = dock.read(cx);
        let g = d.tree().group(first).unwrap();
        let titles: Vec<_> = g
            .tabs
            .iter()
            .map(|t| d.tab(t.id).unwrap().title(cx).to_string())
            .collect();
        (d.active_group(), titles)
    });
    assert_eq!(active_group, first, "the clicked group is active");
    assert_eq!(titles.last().map(String::as_str), Some("terminal"));
    assert_eq!(
        cx.read(|cx| dock.read(cx).active_tab()),
        cx.read(|cx| dock.read(cx).tree().group(first).unwrap().active_tab()),
        "the new tab is focused"
    );
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("new-tab-chat").is_none(), "menu closed");
    })
    .expect("window");

    // The second group's plus opens its own.
    let second = groups[1];
    click(&mut cx, window, ("new-tab", second.0));
    cx.update_window(window, |_, window, _| {
        let b = window.find("new-tab-scratch").bounds();
        let v = window.viewport_size();
        assert!(
            b.right() <= v.width && b.left() >= gpui_kit::px(0.),
            "row {b:?} in the window"
        );
    })
    .expect("w");
    click(&mut cx, window, "new-tab-scratch");
    let last = cx.read(|cx| {
        let d = dock.read(cx);
        let g = d.tree().group(second).unwrap();
        d.tab(g.tabs.last().unwrap().id)
            .unwrap()
            .title(cx)
            .to_string()
    });
    assert_eq!(last, "scratch");
}
