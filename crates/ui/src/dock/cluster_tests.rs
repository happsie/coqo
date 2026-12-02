// SPDX-License-Identifier: Apache-2.0

//! User-made tab groups, driven through the strip and its menus.

use gpui_kit::{
    AnyWindowHandle, AppContext as _, ElementId, Entity, TestAppContext, test::TestWindowExt as _,
};

use super::{
    scroll_tests::{Plain, open, redraw},
    tree::{ClusterColor, ClusterTarget},
    *,
};

fn add_tabs(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    dock: &Entity<Dock>,
    n: usize,
) -> Vec<TabId> {
    (0..n)
        .map(|i| {
            let tab = AnyTab::new(cx.new(|_| Plain(format!("tab-{i}").into())));
            let id = window
                .update(cx, |_, window, app| {
                    dock.update(app, |d, cx| d.open_tab(tab, window, cx))
                })
                .expect("open tab");
            redraw(cx, window);
            id
        })
        .collect()
}

fn click(cx: &mut TestAppContext, window: AnyWindowHandle, id: impl Into<ElementId>) {
    let id = id.into();
    cx.update_window(window, |_, window, cx| window.click(id, cx))
        .expect("click");
    redraw(cx, window);
}

fn right_click(cx: &mut TestAppContext, window: AnyWindowHandle, id: impl Into<ElementId>) {
    let id = id.into();
    cx.update_window(window, |_, window, cx| window.right_click(id, cx))
        .expect("right click");
    redraw(cx, window);
}

fn shown(cx: &mut TestAppContext, window: AnyWindowHandle, id: impl Into<ElementId>) -> bool {
    let id = id.into();
    cx.update_window(window, |_, window, _| window.try_find(id).is_some())
        .expect("window")
}

fn pane(cx: &TestAppContext, dock: &Entity<Dock>) -> TabGroup {
    cx.read(|cx| {
        let d = dock.read(cx);
        d.tree().group(d.active_group()).unwrap().clone()
    })
}

#[test]
fn the_tab_menu_makes_a_group_and_the_chip_menu_edits_it() {
    let (mut cx, window, dock) = open();
    let t = add_tabs(&mut cx, window, &dock, 3);

    // Add to new group: a coloured chip appears and the name is asked for.
    right_click(&mut cx, window, ("tab", t[1].0));
    click(&mut cx, window, "dock-menu-new-group");
    assert!(shown(&mut cx, window, "cluster-rename"));
    let group = pane(&cx, &dock);
    let cluster = group.clusters[0].clone();
    assert_eq!(cluster.color, ClusterColor::Blue);
    assert_eq!(group.cluster_of(t[1]), Some(cluster.id));
    assert!(shown(&mut cx, window, ("cluster-chip", cluster.id.0)));
    assert!(shown(&mut cx, window, ("tab-accent", t[1].0)));
    assert!(!shown(&mut cx, window, ("tab-accent", t[0].0)));
    let gid = group.id;
    window
        .update(&mut cx, |_, _, app| {
            dock.update(app, |d, cx| d.rename_cluster(gid, cluster.id, "Docs", cx))
        })
        .unwrap();
    redraw(&mut cx, window);

    // Another tab joins from "Add to group".
    right_click(&mut cx, window, ("tab", t[0].0));
    click(&mut cx, window, "dock-menu-add-to-group");
    click(&mut cx, window, ("dock-menu-group", cluster.id.0));
    let group = pane(&cx, &dock);
    assert_eq!(group.cluster_run(cluster.id), Some(0..2));
    assert_eq!(group.tabs[0].id, t[1], "joining moves the tab into the run");

    // Click the chip: collapsed, its tabs hide. Again: expanded.
    click(&mut cx, window, ("cluster-chip", cluster.id.0));
    assert!(pane(&cx, &dock).cluster(cluster.id).unwrap().collapsed);
    assert!(!shown(&mut cx, window, ("tab", t[1].0)));
    assert!(shown(&mut cx, window, ("tab", t[2].0)));
    click(&mut cx, window, ("cluster-chip", cluster.id.0));
    assert!(shown(&mut cx, window, ("tab", t[1].0)));

    // Recolour from the chip menu.
    right_click(&mut cx, window, ("cluster-chip", cluster.id.0));
    click(&mut cx, window, ("dock-menu-color", 3usize));
    assert_eq!(
        pane(&cx, &dock).cluster(cluster.id).unwrap().color,
        ClusterColor::Peach
    );

    // Remove one tab from the group, then ungroup the rest.
    right_click(&mut cx, window, ("tab", t[0].0));
    click(&mut cx, window, "dock-menu-remove");
    assert_eq!(pane(&cx, &dock).cluster_of(t[0]), None);
    right_click(&mut cx, window, ("cluster-chip", cluster.id.0));
    click(&mut cx, window, "dock-menu-ungroup");
    assert!(pane(&cx, &dock).clusters.is_empty());
    assert!(!shown(&mut cx, window, ("cluster-chip", cluster.id.0)));
    assert_eq!(pane(&cx, &dock).tabs.len(), 3, "ungrouping closes nothing");
}

#[test]
fn closing_a_group_closes_its_tabs() {
    let (mut cx, window, dock) = open();
    let t = add_tabs(&mut cx, window, &dock, 3);
    let id = dock.update(&mut cx, |d, cx| {
        let id = d.group_tab(t[0], ClusterTarget::New, cx).unwrap();
        d.group_tab(t[1], ClusterTarget::Existing(id), cx);
        id
    });
    redraw(&mut cx, window);
    right_click(&mut cx, window, ("cluster-chip", id.0));
    click(&mut cx, window, "dock-menu-close");
    let group = pane(&cx, &dock);
    assert_eq!(group.tabs.iter().map(|s| s.id).collect::<Vec<_>>(), [t[2]]);
    assert!(cx.read(|cx| dock.read(cx).tab(t[0]).is_none()));
}

#[test]
fn groups_survive_a_restart() {
    let (mut cx, window, dock) = open();
    cx.update(|cx| {
        register_tab_kind(cx, "plain", |_, _, cx| {
            Some(AnyTab::new(cx.new(|_| Plain("restored".into()))))
        });
    });
    let t = add_tabs(&mut cx, window, &dock, 3);
    let gid = pane(&cx, &dock).id;
    let id = dock.update(&mut cx, |d, cx| {
        let id = d.group_tab(t[1], ClusterTarget::New, cx).unwrap();
        d.group_tab(t[2], ClusterTarget::Existing(id), cx);
        d.rename_cluster(gid, id, "Docs", cx);
        d.recolor_cluster(gid, id, ClusterColor::Lavender, cx);
        id
    });
    // Collapsed state is saved too; expand again so the chip is checked below.
    let saved = cx.read(|cx| dock.read(cx).snapshot(cx));
    let json = serde_json::to_string(&saved).unwrap();

    let restored = window
        .update(&mut cx, |_, window, app| {
            let root = serde_json::from_str(&json).unwrap();
            app.new(|cx| Dock::restore(root, window, cx))
        })
        .unwrap();
    let group = cx.read(|cx| {
        let d = restored.read(cx);
        d.tree().groups()[0].clone()
    });
    let cluster = group.cluster(id).expect("cluster restored");
    assert_eq!(
        (cluster.name.as_str(), cluster.color),
        ("Docs", ClusterColor::Lavender)
    );
    assert_eq!(group.cluster_run(id), Some(1..3));
    assert_eq!(group.tabs.len(), 3);
}

/// Renders the strip with groups, and the two menus, to PNGs for the design
/// doc. Needs a GPU: `cargo test -p coqo-ui --features test-support -- --ignored tab_group_screenshots`.
/// Writes to `$COQO_SHOT_DIR` (default: the system temp dir).
#[cfg(feature = "test-support")]
#[test]
#[ignore = "needs a GPU; run manually"]
fn tab_group_screenshots() {
    use gpui_kit::{point, px, size};

    use crate::{Appearance, test::render_offscreen};

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for shot in ["", "-chip-menu", "-tab-menu"] {
            let image = render_offscreen(appearance, size(900., 300.), |window, cx| {
                cx.new(|cx| {
                    let mut dock = Dock::new(cx);
                    let titles = [
                        "README.md",
                        "tab_strip.rs",
                        "dock.rs",
                        "Review #593",
                        "chat",
                        "store.rs",
                        "notes.md",
                    ];
                    let ids: Vec<_> = titles
                        .iter()
                        .map(|t| {
                            let tab = AnyTab::new(cx.new(|_| Plain((*t).into())));
                            dock.open_tab(tab, window, cx)
                        })
                        .collect();
                    let gid = dock.active_group();
                    let a = dock.group_tab(ids[1], ClusterTarget::New, cx).unwrap();
                    dock.group_tab(ids[2], ClusterTarget::Existing(a), cx);
                    dock.rename_cluster(gid, a, "Dock", cx);
                    let b = dock.group_tab(ids[3], ClusterTarget::New, cx).unwrap();
                    dock.group_tab(ids[4], ClusterTarget::Existing(b), cx);
                    dock.rename_cluster(gid, b, "PR", cx);
                    dock.recolor_cluster(gid, b, ClusterColor::Rose, cx);
                    let c = dock.group_tab(ids[5], ClusterTarget::New, cx).unwrap();
                    dock.group_tab(ids[6], ClusterTarget::Existing(c), cx);
                    dock.recolor_cluster(gid, c, ClusterColor::Sand, cx);
                    dock.toggle_cluster(gid, c, window, cx);
                    dock.activate_tab(ids[2], window, cx);
                    match shot {
                        "-chip-menu" => {
                            dock.cluster_menu_for_tests(a, point(px(150.), px(50.)), cx)
                        }
                        "-tab-menu" => dock.tab_menu_for_tests(ids[0], point(px(40.), px(50.)), cx),
                        _ => {}
                    }
                    dock
                })
            })
            .expect("offscreen render");
            let path = dir.join(format!("tab-groups{shot}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}

/// A tab that becomes another (#673): it hands its place over when asked.
struct Becomes {
    next: Option<AnyTab>,
    closed: std::rc::Rc<std::cell::Cell<bool>>,
}

impl gpui_kit::Render for Becomes {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        gpui_kit::div()
    }
}

impl TabItem for Becomes {
    fn kind(&self) -> gpui_kit::SharedString {
        "becomes".into()
    }
    fn title(&self, _: &gpui_kit::App) -> gpui_kit::SharedString {
        "before".into()
    }
    fn on_close(&mut self, _: &mut gpui_kit::Context<Self>) {
        self.closed.set(true);
    }
    fn take_successor(&mut self, _: &mut gpui_kit::Context<Self>) -> Option<AnyTab> {
        self.next.take()
    }
}

#[test]
fn a_tab_that_becomes_another_hands_over_its_place() {
    let (mut cx, window, dock) = open();
    let t = add_tabs(&mut cx, window, &dock, 2);
    let closed = std::rc::Rc::new(std::cell::Cell::new(false));
    let tab = cx.new(|_| Becomes {
        next: None,
        closed: closed.clone(),
    });
    let id = window
        .update(&mut cx, |_, window, app| {
            dock.update(app, |d, cx| {
                d.open_tab_at(
                    AnyTab::new(tab.clone()),
                    TabTarget::Before(t[1]),
                    window,
                    cx,
                )
            })
        })
        .unwrap();
    redraw(&mut cx, window);

    let after = AnyTab::new(cx.new(|_| Plain("after".into())));
    cx.update(|cx| {
        tab.update(cx, |tab, cx| {
            tab.next = Some(after);
            cx.notify();
        })
    });
    redraw(&mut cx, window);

    let (kinds, title, place, active) = cx.read(|cx| {
        let d = dock.read(cx);
        let tabs = d.tree().tabs();
        let kinds: Vec<String> = tabs.iter().map(|t| t.kind.clone()).collect();
        let place = tabs.iter().position(|s| s.id == id);
        (kinds, d.tab(id).unwrap().title(cx), place, d.active_tab())
    });
    assert_eq!(kinds, ["plain", "plain", "plain"], "a new kind");
    assert_eq!(place, Some(1), "in the same place");
    assert_eq!(title, "after");
    assert_eq!(active, Some(id), "still shown");
    assert!(!closed.get(), "handing over is not closing");
}
