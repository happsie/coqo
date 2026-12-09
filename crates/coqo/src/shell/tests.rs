// SPDX-License-Identifier: Apache-2.0

use std::{rc::Rc, time::Duration};

use coqo_ui::{
    Appearance, Palette, Tokens,
    dock::{
        AnyTab, Dock, Edge, MissingTab, NodeId, PaneNode, SplitAxis, TabId, TabItem, TabTarget,
        register_tab_kind,
        store::{LAYOUT_VERSION, LayoutStore, MemoryLayoutStore, SidebarLayout, WorkbenchLayout},
    },
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Context, ElementId, Entity,
        InteractiveElement as _, IntoElement, Keystroke, ParentElement as _, Pixels, Point, Render,
        SharedString, StatefulInteractiveElement as _, Styled as _, Window, WindowBounds,
        WindowOptions, div, point, px, size,
    },
    serde_json::{Value, json},
    slots::{SidebarPane, SidebarPanes, Slot, Slots},
    test::{TestAppContext, TestWindowExt as _},
    widgets::TestSupportExt as _,
};

use super::{DEFAULT_WORKSPACE, Shell};
use crate::welcome;

/// A second tab kind, so tests mix kinds. Keyed by name.
struct NoteTab {
    name: String,
}

impl TabItem for NoteTab {
    fn kind(&self) -> SharedString {
        "note".into()
    }
    fn title(&self, _: &App) -> SharedString {
        self.name.clone().into()
    }
    fn key(&self, _: &App) -> Option<SharedString> {
        Some(self.name.clone().into())
    }
    fn save(&self, _: &App) -> Value {
        json!({ "name": self.name })
    }
}

impl Render for NoteTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.name.clone())
    }
}

fn note(name: &str, cx: &mut App) -> AnyTab {
    let name = name.to_owned();
    AnyTab::new(cx.new(|_| NoteTab { name }))
}

struct Harness {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

fn open_with(store: MemoryLayoutStore, appearance: Appearance) -> Harness {
    let cx = TestAppContext::single();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(appearance, cx);
        super::init(cx);
        register_tab_kind(cx, "note", |state, _, cx| {
            let name = state.get("name")?.as_str()?.to_owned();
            Some(AnyTab::new(cx.new(|_| NoteTab { name })))
        });
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1440.), px(900.)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            cx.new(|cx| Shell::new(Rc::new(store), DEFAULT_WORKSPACE, window, cx))
        })
        .expect("open shell window")
    });
    let shell = shell;
    Harness { cx, window, shell }
}

fn open(appearance: Appearance) -> Harness {
    open_with(MemoryLayoutStore::default(), appearance)
}

impl Harness {
    /// Render a frame, then run `f` against the window.
    fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    fn dock<R>(&mut self, f: impl FnOnce(&mut Dock, &mut Window, &mut Context<Dock>) -> R) -> R {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx
            .update_window(self.window, |_, window, cx| {
                dock.update(cx, |dock, cx| f(dock, window, cx))
            })
            .unwrap()
    }

    fn groups(&mut self) -> Vec<NodeId> {
        self.dock(|d, _, _| d.tree().groups().iter().map(|g| g.id).collect())
    }

    fn bounds(&mut self, id: impl Into<ElementId>) -> Bounds<Pixels> {
        let id = id.into();
        self.frame(|window, _| window.find(id).bounds())
    }

    fn group_bounds(&mut self, group: NodeId) -> Bounds<Pixels> {
        self.bounds(("group", group.0))
    }

    fn tab_kinds(&mut self) -> Vec<Vec<String>> {
        self.dock(|d, _, _| {
            d.tree()
                .groups()
                .iter()
                .map(|g| g.tabs.iter().map(|t| t.kind.clone()).collect())
                .collect()
        })
    }

    fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
        self.frame(|window, cx| window.drag(from, to, cx));
    }

    fn press(&mut self, keys: &'static str) {
        self.frame(|window, cx| {
            window.dispatch_keystroke(Keystroke::parse(keys).unwrap(), cx);
        });
    }

    fn layout(&mut self) -> WorkbenchLayout {
        self.cx.read(|cx| self.shell.read(cx).layout(cx))
    }

    fn save_now(&mut self) {
        self.cx
            .update(|cx| self.shell.update(cx, |s, cx| s.save_now(cx)));
    }
}

#[cfg(target_os = "macos")]
const SPLIT_RIGHT: &str = "cmd-\\";
#[cfg(not(target_os = "macos"))]
const SPLIT_RIGHT: &str = "ctrl-\\";
#[cfg(target_os = "macos")]
const SPLIT_DOWN: &str = "cmd-alt-\\";
#[cfg(not(target_os = "macos"))]
const SPLIT_DOWN: &str = "ctrl-alt-\\";
#[cfg(target_os = "macos")]
const CLOSE_TAB: &str = "cmd-w";
#[cfg(not(target_os = "macos"))]
const CLOSE_TAB: &str = "ctrl-w";

#[test]
fn renders_board_one_chrome() {
    let mut h = open(Appearance::Dark);
    let group = h.groups()[0];
    h.frame(|window, _| {
        for id in [
            "top-bar",
            "command-search",
            "bolt",
            "daemon-status",
            "workspace-rail",
            "sidebar",
            "sidebar-files",
            "sidebar-files-pane",
            "main",
            "empty-state",
            "status-bar",
        ] {
            let el = window.find(id);
            assert!(el.visible(), "{id} is not visible");
            assert!(el.bounds().size.width > px(0.), "{id} has no width");
        }
        assert!(window.find(("tab-strip", group.0)).visible());
        assert!(window.find(("split", group.0)).visible());

        let top = window.find("top-bar").bounds();
        let rail = window.find("workspace-rail").bounds();
        let sidebar = window.find("sidebar").bounds();
        let main = window.find("main").bounds();
        let panel = window.find(("group", group.0)).bounds();
        let status = window.find("status-bar").bounds();

        // Rail, sidebar and main sit left to right, 10 px apart.
        assert_eq!(sidebar.left() - rail.right(), px(10.));
        assert_eq!(main.left() - sidebar.right(), px(10.));
        // The top bar is above the panels and the status bar below them.
        assert_eq!(rail.top() - top.bottom(), px(10.));
        assert_eq!(status.top() - main.bottom(), px(10.));
        // 10 px window padding, fixed rail and sidebar widths, main takes the rest.
        assert_eq!(rail.left(), px(10.));
        assert_eq!(rail.size.width, px(52.));
        // The default, widened to what the tab strip needs.
        assert!(sidebar.size.width >= px(250.));
        assert_eq!(main.right(), px(1430.));
        assert!(main.size.width > px(1000.));
        // One group fills the tab area as one floating panel.
        assert_eq!(panel, main);
    });
}

#[test]
fn explicit_appearance_selects_its_palette() {
    let h = open(Appearance::Light);
    h.cx.update(|cx| {
        let tokens = cx.global::<Tokens>();
        assert_eq!(tokens.choice, Appearance::Light);
        assert_eq!(tokens.palette, Palette::LIGHT);
    });
    let h = open(Appearance::Dark);
    h.cx.update(|cx| assert_eq!(cx.global::<Tokens>().palette, Palette::DARK));
}

#[test]
fn splits_right_and_down_into_panels_ten_px_apart() {
    let mut h = open(Appearance::Dark);
    h.dock(|d, window, cx| d.open_tab(welcome::new(cx), window, cx));
    let main = h.bounds("main");

    h.press(SPLIT_RIGHT);
    let groups = h.groups();
    assert_eq!(groups.len(), 2);
    let (left, right) = (h.group_bounds(groups[0]), h.group_bounds(groups[1]));
    assert_eq!(right.left() - left.right(), px(10.));
    assert_eq!(left.left(), main.left());
    assert_eq!(right.right(), main.right());
    assert!((left.size.width - right.size.width).abs() <= px(1.));
    // The split duplicates the tab, and the new group is active.
    assert_eq!(h.tab_kinds(), [["welcome"], ["welcome"]]);
    assert_eq!(h.dock(|d, _, _| d.active_group()), groups[1]);

    h.press(SPLIT_DOWN);
    let groups = h.groups();
    assert_eq!(groups.len(), 3);
    let (top, bottom) = (h.group_bounds(groups[1]), h.group_bounds(groups[2]));
    assert_eq!(bottom.top() - top.bottom(), px(10.));
    assert_eq!(top.left(), bottom.left());
    let shape = h.dock(|d, _, _| match d.tree().root() {
        PaneNode::Split { axis, children, .. } => (
            *axis,
            matches!(
                children[1],
                PaneNode::Split {
                    axis: SplitAxis::Column,
                    ..
                }
            ),
        ),
        PaneNode::Group(_) => panic!("expected a split"),
    });
    assert_eq!(shape, (SplitAxis::Row, true));

    // Closing the bottom tab collapses the column back into the row.
    h.press(CLOSE_TAB);
    assert_eq!(h.groups().len(), 2);
}

#[test]
fn shift_clicking_the_split_button_splits_down() {
    let mut h = open(Appearance::Dark);
    let group = h.groups()[0];
    // An empty group splits off a Welcome tab.
    h.frame(|window, cx| {
        window.click_with_modifiers(("split", group.0), coqo_ui::gpui::Modifiers::shift(), cx)
    });
    let groups = h.groups();
    assert_eq!(groups.len(), 1, "the empty group gives way to the new one");
    assert_eq!(h.tab_kinds(), [["welcome"]]);
    h.frame(|window, cx| window.click(("split", groups[0].0), cx));
    let groups = h.groups();
    assert_eq!(groups.len(), 2);
    let (a, b) = (h.group_bounds(groups[0]), h.group_bounds(groups[1]));
    assert_eq!(b.left() - a.right(), px(10.));
}

#[test]
fn any_tab_kind_drags_onto_the_edge_of_any_group() {
    let mut h = open(Appearance::Dark);
    let note_tab = h.dock(|d, window, cx| {
        d.open_tab(welcome::new(cx), window, cx);
        d.open_tab(note("notes.md", cx), window, cx)
    });
    let group = h.groups()[0];

    // Drag the note tab to the right edge of its own group: a new group.
    let from = h.bounds(("tab", note_tab.0)).center();
    let content = h.bounds(("group-content", group.0));
    let to = point(content.right() - px(20.), content.center().y);
    h.drag(from, to);
    assert_eq!(h.tab_kinds(), [["welcome"], ["note"]]);
    let groups = h.groups();
    assert_eq!(
        h.group_bounds(groups[1]).left() - h.group_bounds(groups[0]).right(),
        px(10.)
    );

    // Drag the welcome tab onto the bottom edge of the note group.
    let welcome_tab = h.dock(|d, _, _| d.tree().groups()[0].tabs[0].id);
    let from = h.bounds(("tab", welcome_tab.0)).center();
    let content = h.bounds(("group-content", groups[1].0));
    let to = point(content.center().x, content.bottom() - px(20.));
    h.drag(from, to);
    // Its old group closed; the note group split into a column.
    assert_eq!(h.tab_kinds(), [["note"], ["welcome"]]);
    let groups = h.groups();
    let (top, bottom) = (h.group_bounds(groups[0]), h.group_bounds(groups[1]));
    assert_eq!(bottom.top() - top.bottom(), px(10.));

    // Drag the welcome tab back onto the note tab: one group again.
    let from = h.bounds(("tab", welcome_tab.0)).center();
    let to = h.bounds(("tab", note_tab.0)).center();
    h.drag(from, to);
    assert_eq!(h.tab_kinds(), [["welcome", "note"]]);
    // No drop indicator is left behind.
    assert!(h.frame(|window, _| window.try_find("drop-indicator").is_none()));
}

#[test]
fn dragging_into_the_middle_of_a_group_merges_into_it() {
    let mut h = open(Appearance::Dark);
    let a = h.dock(|d, window, cx| d.open_tab(note("a", cx), window, cx));
    h.dock(|d, window, cx| {
        let group = d.active_group();
        d.open_tab_at(
            note("b", cx),
            TabTarget::Split {
                group,
                edge: Edge::Right,
            },
            window,
            cx,
        );
    });
    let right = h.groups()[1];
    let from = h.bounds(("tab", a.0)).center();
    let to = h.bounds(("group-content", right.0)).center();
    h.drag(from, to);
    assert_eq!(h.tab_kinds(), [["note", "note"]]);
    let names = h.dock(|d, _, cx| {
        d.tree().groups()[0]
            .tabs
            .iter()
            .map(|t| d.tab(t.id).unwrap().title(cx).to_string())
            .collect::<Vec<_>>()
    });
    assert_eq!(names, ["b", "a"]);
}

#[test]
fn the_close_button_closes_the_tab_and_collapses_the_split() {
    let mut h = open(Appearance::Dark);
    h.dock(|d, window, cx| d.open_tab(welcome::new(cx), window, cx));
    h.press(SPLIT_RIGHT);
    let tab = h.dock(|d, _, _| d.active_tab().unwrap());
    h.frame(|window, cx| {
        window.hover(("tab", tab.0), cx);
        window.click(("tab-close", tab.0), cx);
    });
    assert_eq!(h.groups().len(), 1);
    let (group, main) = (h.groups()[0], h.bounds("main"));
    assert_eq!(h.group_bounds(group), main);
}

#[test]
fn dragging_the_gap_between_groups_resizes_the_split() {
    let mut h = open(Appearance::Dark);
    h.dock(|d, window, cx| d.open_tab(welcome::new(cx), window, cx));
    h.press(SPLIT_RIGHT);
    let split = h.dock(|d, _, _| d.tree().root().id());
    let groups = h.groups();
    let before = h.group_bounds(groups[0]).size.width;
    let handle = h.bounds(ElementId::Name(
        format!("split-handle-{}-0", split.0).into(),
    ));
    assert_eq!(handle.size.width, px(10.));
    let from = handle.center();
    h.drag(from, point(from.x + px(200.), from.y));
    let after = h.group_bounds(groups[0]).size.width;
    assert!(
        (after - before - px(200.)).abs() <= px(1.),
        "{before:?} -> {after:?}"
    );
    // The gap stays 10 px.
    assert_eq!(
        h.group_bounds(groups[1]).left() - h.group_bounds(groups[0]).right(),
        px(10.)
    );
}

#[test]
fn dragging_the_sidebar_edge_resizes_it_within_limits() {
    let mut h = open(Appearance::Dark);
    let before = h.bounds("sidebar").size.width;
    let from = h.bounds("sidebar-handle").center();
    h.drag(from, point(from.x + px(100.), from.y));
    assert_eq!(h.bounds("sidebar").size.width, before + px(100.));
    let from = h.bounds("sidebar-handle").center();
    h.drag(from, point(px(20.), from.y));
    assert_eq!(h.bounds("sidebar").size.width, px(180.));
}

#[test]
fn dragging_the_chats_edge_resizes_the_section_within_limits_and_keeps_it() {
    let store = MemoryLayoutStore::default();
    let mut h = open_with(store.clone(), Appearance::Dark);
    assert_eq!(
        h.layout().sidebar.chats_height,
        None,
        "rows decide at first"
    );
    let sidebar = h.bounds("sidebar");
    let from = h.bounds("sidebar-chats-handle").center();
    h.drag(from, point(from.x, from.y - px(100.)));
    let chats = h.bounds("sidebar-chats-box").size.height;
    // The box is the section and the room under it.
    let first = h.layout().sidebar.chats_height.unwrap();
    assert_eq!(chats, px(first) + px(14.));
    // Up to what leaves the pane above 160 px, down to 60 px.
    let from = h.bounds("sidebar-chats-handle").center();
    h.drag(from, point(from.x, sidebar.top()));
    assert_eq!(
        h.layout().sidebar.chats_height,
        Some((sidebar.size.height - px(160.)).as_f32())
    );
    let from = h.bounds("sidebar-chats-handle").center();
    h.drag(from, point(from.x, sidebar.bottom()));
    assert_eq!(h.layout().sidebar.chats_height, Some(60.));
    // It comes back with the layout.
    h.save_now();
    let mut second = open_with(store, Appearance::Dark);
    assert_eq!(second.layout().sidebar.chats_height, Some(60.));
}

#[test]
fn layout_restores_after_restart() {
    let store = MemoryLayoutStore::default();
    let mut first = open_with(store.clone(), Appearance::Dark);
    first.dock(|d, window, cx| {
        d.open_tab(welcome::new(cx), window, cx);
        let group = d.active_group();
        d.open_tab_at(
            note("plan.md", cx),
            TabTarget::Split {
                group,
                edge: Edge::Right,
            },
            window,
            cx,
        );
        d.open_tab(note("todo.md", cx), window, cx);
    });
    let before = first.bounds("sidebar").size.width;
    let from = first.bounds("sidebar-handle").center();
    first.drag(from, point(from.x + px(40.), from.y));
    first.frame(|window, cx| window.click("sidebar-git", cx));
    first.save_now();
    let saved = first.layout();
    assert_eq!(
        store.load(DEFAULT_WORKSPACE).unwrap().as_ref(),
        Some(&saved)
    );
    assert_eq!(saved.sidebar.width, (before + px(40.)).as_f32());
    assert_eq!(saved.sidebar.pane.as_deref(), Some("git"));

    // A fresh UI against the same store comes back the same.
    let mut second = open_with(store, Appearance::Dark);
    assert_eq!(second.layout(), saved);
    assert_eq!(second.tab_kinds(), [vec!["welcome"], vec!["note", "note"]]);
    assert_eq!(second.bounds("sidebar").size.width, before + px(40.));
    assert!(second.frame(|window, _| window.find("sidebar-git-pane").visible()));
    let groups = second.groups();
    assert_eq!(
        second.group_bounds(groups[1]).left() - second.group_bounds(groups[0]).right(),
        px(10.)
    );
}

#[test]
fn changes_are_saved_without_an_explicit_save() {
    let store = MemoryLayoutStore::default();
    let mut h = open_with(store.clone(), Appearance::Dark);
    h.dock(|d, window, cx| d.open_tab(welcome::new(cx), window, cx));
    assert_eq!(store.load(DEFAULT_WORKSPACE).unwrap(), None);
    h.cx.executor().advance_clock(Duration::from_secs(1));
    h.cx.run_until_parked();
    let saved = store.load(DEFAULT_WORKSPACE).unwrap().expect("saved");
    assert_eq!(saved, h.layout());
}

#[test]
fn unknown_tab_kinds_survive_a_round_trip() {
    let store = MemoryLayoutStore::default();
    let dock: PaneNode = coqo_ui::serde_json::from_value(json!({
        "type": "group", "id": 1,
        "tabs": [
            { "id": 2, "kind": "from-a-removed-mod", "state": { "x": 1 } },
            { "id": 3, "kind": "note", "state": { "bad": true } },
            { "id": 4, "kind": "note", "state": { "name": "kept" } }
        ]
    }))
    .unwrap();
    let layout = WorkbenchLayout {
        version: LAYOUT_VERSION,
        sidebar: SidebarLayout {
            width: 250.,
            pane: None,
            collapsed: None,
            chats_height: None,
        },
        dock,
    };
    store.save(DEFAULT_WORKSPACE, &layout).unwrap();
    let mut h = open_with(store, Appearance::Dark);
    // The unknown kind is a placeholder; the note its builder declined is gone.
    assert_eq!(h.tab_kinds(), [["from-a-removed-mod", "note"]]);
    let missing = h.dock(|d, _, _| {
        let id = d.tree().groups()[0].tabs[0].id;
        d.tab(id).unwrap().downcast::<MissingTab>().is_some()
    });
    assert!(missing);
    let PaneNode::Group(group) = h.layout().dock else {
        panic!("expected a group")
    };
    assert_eq!(group.tabs[0].state, json!({ "x": 1 }));
}

#[test]
fn opening_a_tab_with_the_same_key_shows_the_open_one() {
    let mut h = open(Appearance::Dark);
    let a = h.dock(|d, window, cx| d.open_tab(note("a", cx), window, cx));
    h.dock(|d, window, cx| d.open_tab(note("b", cx), window, cx));
    let again = h.dock(|d, window, cx| d.open_tab(note("a", cx), window, cx));
    assert_eq!(again, a);
    assert_eq!(h.dock(|d, _, _| d.active_tab()), Some(a));
    assert_eq!(h.tab_kinds(), [["note", "note"]]);
    assert!(h.dock(|d, _, cx| d.find_tab("note", "b", cx).is_some()));
}

#[test]
fn mods_fill_the_status_bar_and_top_bar_slots() {
    let mut h = open(Appearance::Dark);
    h.cx.update(|cx| {
        Slots::register(cx, Slot::StatusBarEnd, "test.memory", 50, |_, _| {
            div()
                .id("test-memory")
                .test_support()
                .child("1.4 GB")
                .into_any_element()
        });
        Slots::register(cx, Slot::TopBarStart, "test.branch", 0, |_, _| {
            div()
                .id("test-branch")
                .test_support()
                .child("main")
                .into_any_element()
        });
    });
    h.frame(|window, _| {
        let memory = window.find("test-memory").bounds();
        let status = window.find("status-bar").bounds();
        assert!(status.contains(&memory.center()));
        let branch = window.find("test-branch").bounds();
        let top = window.find("top-bar").bounds();
        assert!(top.contains(&branch.center()));
        assert!(branch.right() < window.find("command-search").bounds().left());
    });
}

/// The slim top bar (#1164): 32 px, the search, the bolt and the `coqod`
/// control inside it, and a window with no workspace says so there, left of
/// the search, in both themes.
#[test]
fn the_slim_top_bar_holds_its_controls_and_says_when_no_workspace_is_open() {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let mut h = open(appearance);
        h.frame(|window, _| {
            let top = window.find("top-bar").bounds();
            assert_eq!(top.size.height, px(32.));
            for id in ["command-search", "bolt", "daemon-status"] {
                let b = window.find(id).bounds();
                assert!(
                    b.top() >= top.top() && b.bottom() <= top.bottom(),
                    "{id} {b:?} leaves the top bar {top:?}"
                );
            }
            let name = window.find("workspace-name");
            assert!(name.visible());
            assert!(top.contains(&name.bounds().center()));
            assert!(name.bounds().right() <= window.find("command-search").bounds().left());
            assert!(window.try_find("top-bar-mark").is_none());
        });
    }
}

/// Pane tabs are icons (#1164): narrower than their titles, the title in
/// the tooltip; a mod's pane, with no icon, keeps its title.
#[test]
fn pane_tabs_are_icons_and_a_pane_without_one_keeps_its_title() {
    let mut h = open(Appearance::Dark);
    register_long_panes(&mut h, &[("mod:a:recent", "Recent things")]);
    // Wide enough for the mod's tab too (at the default it waits in More).
    let from = h.bounds("sidebar-handle").center();
    h.drag(from, point(from.x + px(120.), from.y));
    let sidebar = h.bounds("sidebar");
    let mut right = sidebar.left();
    for id in ["files", "search", "questions", "git"] {
        let tab = h.bounds(format!("sidebar-{id}"));
        assert!(tab.size.width <= px(40.), "{id} is an icon: {tab:?}");
        assert!(tab.left() >= right, "{id} overlaps its neighbour");
        right = tab.right();
    }
    let titled = h.bounds("sidebar-mod:a:recent");
    assert!(
        titled.size.width > px(60.),
        "the mod's pane shows its title"
    );
    assert!(titled.right() <= sidebar.right());
    h.frame(|window, cx| window.hover("sidebar-git", cx));
    h.cx.executor().advance_clock(Duration::from_secs(1));
    h.cx.run_until_parked();
    h.frame(|window, _| {
        assert_eq!(
            window.find("tooltip").label(),
            Some("Git"),
            "the title is in the tooltip"
        );
    });
}

/// At 900x600 with the sidebar opened by hand, the frame's rows stay
/// inside the window and apart.
#[test]
fn the_frame_fits_a_small_window() {
    let mut h = open(Appearance::Dark);
    h.cx.simulate_window_resize(h.window, size(px(900.), px(600.)));
    h.frame(|window, cx| window.click("rail-sidebar", cx));
    h.frame(|window, _| {
        let view = window.viewport_size();
        let top = window.find("top-bar").bounds();
        let sidebar = window.find("sidebar").bounds();
        let status = window.find("status-bar").bounds();
        for (id, b) in [
            ("top-bar", top),
            ("sidebar", sidebar),
            ("status-bar", status),
        ] {
            assert!(
                b.right() <= view.width && b.bottom() <= view.height,
                "{id} {b:?} leaves the window"
            );
        }
        assert!(top.bottom() <= sidebar.top());
        assert!(sidebar.bottom() <= status.top());
        let close = window.find("sidebar-close").bounds();
        assert!(sidebar.contains(&close.center()));
    });
}

/// A sidebar pane that opens a note tab, as the file tree will open files.
struct OpenerPane {
    dock: coqo_ui::gpui::WeakEntity<Dock>,
}

impl Render for OpenerPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dock = self.dock.clone();
        div()
            .id("opener")
            .test_support()
            .size(px(100.))
            .on_click(cx.listener(move |_, _, window, cx| {
                let tab = note("opened.md", cx);
                dock.update(cx, |dock, cx| dock.open_tab(tab, window, cx))
                    .ok();
            }))
    }
}

#[test]
fn sidebar_panes_are_registered_and_open_tabs() {
    let mut h = open(Appearance::Dark);
    h.cx.update(|cx| {
        SidebarPanes::register(
            cx,
            SidebarPane::new("files", "Files", 0, |dock, _, cx| {
                cx.new(|_| OpenerPane { dock }).into()
            }),
        );
    });
    h.frame(|window, cx| window.click("opener", cx));
    assert_eq!(h.tab_kinds(), [["note"]]);
    let tab = h.dock(|d, _, _| d.active_tab()).unwrap_or(TabId(0));
    h.frame(|window, _| assert!(window.find(("tab", tab.0)).visible()));

    // Switching panes swaps the content.
    h.frame(|window, cx| window.click("sidebar-git", cx));
    h.frame(|window, _| {
        assert!(window.find("sidebar-git-pane").visible());
        assert!(window.try_find("opener").is_none());
    });
}

/// A pane that only exists to make the tab strip longer.
struct EmptyPane;

impl Render for EmptyPane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[test]
fn the_sidebar_opens_wide_enough_for_all_its_tabs() {
    let mut h = open(Appearance::Dark);
    let default = h.bounds("sidebar").size.width;

    // More and longer tabs than 250 px holds: the sidebar opens as wide as
    // the strip needs, and no tab is pushed out by the edge.
    h.cx.update(|cx| {
        for (ix, title) in ["Source control", "Pull requests", "Problems and alerts"]
            .into_iter()
            .enumerate()
        {
            SidebarPanes::register(
                cx,
                SidebarPane::new(format!("long-{ix}"), title, 100 + ix as i32, |_, _, cx| {
                    cx.new(|_| EmptyPane).into()
                }),
            );
        }
    });
    h.frame(|_, _| ());
    let wide = h.bounds("sidebar").size.width;
    // Coqo's own panes are icons (#1164) and fit the default 250 px; the
    // long titled ones need more, so it grows, to 340 px at most, and the
    // extra tabs wait in More past it.
    assert_eq!(default, px(250.), "the icon tabs fit the default");
    assert!(wide > default, "{wide:?}: it grows for the titled tabs");
    assert_eq!(wide, px(340.).min(wide.max(default)));
    assert!(wide <= px(340.), "the default grows to 340 px at most");
    let sidebar = h.bounds("sidebar");
    let ids = [
        "sidebar-git",
        "sidebar-long-0",
        "sidebar-long-1",
        "sidebar-long-2",
    ];
    // The tabs that fit are whole and apart; the rest wait in More.
    let mut right = sidebar.left();
    for id in ids {
        let Some(tab) = h.frame(|window, _| window.try_find(id).map(|e| e.bounds())) else {
            continue;
        };
        assert!(
            tab.left() >= right && tab.right() <= sidebar.right(),
            "{id} {tab:?} overlaps its neighbour or leaves the sidebar {sidebar:?}"
        );
        right = tab.right();
    }
    // A width the user chose is kept as it is, and can go past the default's
    // limit.
    let from = h.bounds("sidebar-handle").center();
    h.drag(from, point(from.x + px(150.), from.y));
    assert_eq!(h.bounds("sidebar").size.width, wide + px(150.));
    let from = h.bounds("sidebar-handle").center();
    h.drag(from, point(px(20.), from.y));
    assert_eq!(h.bounds("sidebar").size.width, px(180.));
}

#[test]
fn the_sidebar_closes_by_its_cross_and_the_choice_is_saved() {
    let store = MemoryLayoutStore::default();
    let mut h = open_with(store.clone(), Appearance::Dark);
    let open = h.bounds("main").left();
    // The cross sits in the sidebar's top-right corner.
    let (sidebar, cross) = (h.bounds("sidebar"), h.bounds("sidebar-close"));
    assert!(cross.right() <= sidebar.right() && sidebar.right() - cross.right() < px(16.));
    assert!(cross.top() - sidebar.top() < px(48.));
    h.frame(|window, cx| window.click("sidebar-close", cx));
    h.frame(|window, _| {
        assert!(window.try_find("sidebar").is_none());
        assert!(window.try_find("sidebar-handle").is_none());
    });
    let rail = h.bounds("workspace-rail");
    assert_eq!(
        h.bounds("main").left(),
        rail.right() + px(10.),
        "the dock takes the room, up to the rail"
    );
    assert!(h.bounds("main").left() < open);
    h.save_now();
    assert_eq!(h.layout().sidebar.collapsed, Some(true));

    // It comes back folded after a restart, and unfolds by hand.
    let mut second = open_with(store, Appearance::Dark);
    second.frame(|window, _| assert!(window.try_find("sidebar").is_none()));
    second.frame(|window, cx| window.click("rail-sidebar", cx));
    second.frame(|window, _| assert!(window.find("sidebar").visible()));
    assert_eq!(second.layout().sidebar.collapsed, Some(false));
}

#[test]
fn the_rail_sidebar_button_sits_above_the_inbox_and_toggles_the_sidebar() {
    let mut h = open(Appearance::Dark);
    let (button, inbox) = (h.bounds("rail-sidebar"), h.bounds("rail-inbox"));
    assert!(
        button.bottom() <= inbox.top(),
        "above the pull-request button"
    );
    assert_eq!(button.left(), inbox.left());
    h.frame(|window, cx| window.click("rail-sidebar", cx));
    h.frame(|window, _| assert!(window.try_find("sidebar").is_none()));
    h.frame(|window, cx| window.click("rail-sidebar", cx));
    h.frame(|window, _| assert!(window.find("sidebar").visible()));
}

#[test]
fn the_sidebar_folds_on_a_narrow_window_until_the_user_says_otherwise() {
    let mut h = open(Appearance::Dark);
    h.frame(|window, _| assert!(window.find("sidebar").visible()));
    let resize = |h: &mut Harness, width: f32| {
        h.cx.simulate_window_resize(h.window, size(px(width), px(800.)));
        h.frame(|_, _| ());
    };

    resize(&mut h, 900.);
    h.frame(|window, _| assert!(window.try_find("sidebar").is_none()));
    // Not a choice: nothing to save.
    assert_eq!(h.layout().sidebar.collapsed, None);

    // Unfolded by hand on the narrow window, it stays while the window does.
    h.frame(|window, cx| window.click("rail-sidebar", cx));
    resize(&mut h, 950.);
    h.frame(|window, _| assert!(window.find("sidebar").visible()));

    // Wide again, the choice gives way; narrow again, it folds.
    resize(&mut h, 1400.);
    h.frame(|window, _| assert!(window.find("sidebar").visible()));
    resize(&mut h, 900.);
    h.frame(|window, _| assert!(window.try_find("sidebar").is_none()));

    // Showing a pane unfolds it.
    h.cx.update(|cx| {
        h.shell.update(cx, |s, cx| {
            s.select_pane("git".into(), cx);
            assert!(!s.sidebar_collapsed());
        })
    });
}

#[test]
fn the_palette_command_toggles_the_sidebar() {
    let mut h = open(Appearance::Dark);
    h.frame(|window, cx| window.dispatch_action(Box::new(super::ToggleSidebar), cx));
    h.frame(|window, _| assert!(window.try_find("sidebar").is_none()));
    h.frame(|window, cx| window.dispatch_action(Box::new(super::ToggleSidebar), cx));
    h.frame(|window, _| assert!(window.find("sidebar").visible()));
    h.cx.read(|cx| {
        let registry = crate::commands::registry::CommandRegistry::try_get(cx).unwrap();
        assert!(registry.get("workbench.toggle_sidebar").is_some());
    });
}

/// What `init`'s modules registered, in a form two runs compare by.
#[derive(Debug, PartialEq, Eq)]
struct Registered {
    /// Each command id's action, keys and context.
    commands: std::collections::BTreeMap<String, (String, Vec<String>, Option<String>)>,
    /// For each keystroke and context, the action that wins (the last bound).
    keys: std::collections::BTreeMap<(String, String), String>,
    /// Each slot's items and the sidebar's panes, in the order they show.
    slots: Vec<Vec<SharedString>>,
    panes: Vec<SharedString>,
    /// The features adding window actions.
    window_actions: Vec<&'static str>,
}

fn registered(modules: &[super::Module]) -> Registered {
    let cx = TestAppContext::single();
    cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        for (_, init) in modules {
            init(cx);
        }
        let registry = crate::commands::registry::CommandRegistry::try_get(cx).unwrap();
        let commands = registry
            .commands()
            .iter()
            .map(|c| {
                let keys = c.keys.iter().map(|k| k.to_string()).collect();
                let context = c.context.as_ref().map(|c| c.to_string());
                (
                    c.id.to_string(),
                    (c.action.name().to_owned(), keys, context),
                )
            })
            .collect();
        let mut keys = std::collections::BTreeMap::new();
        let keymap = cx.key_bindings();
        for b in keymap.borrow().bindings() {
            let strokes: Vec<String> = b
                .keystrokes()
                .iter()
                .map(|k| k.inner().unparse(cx.platform_info().os))
                .collect();
            let context = b.predicate().map(|p| p.to_string()).unwrap_or_default();
            keys.insert((strokes.join(" "), context), b.action().name().to_owned());
        }
        let slots = [
            Slot::TopBarStart,
            Slot::TopBarEnd,
            Slot::StatusBarStart,
            Slot::StatusBarEnd,
        ]
        .into_iter()
        .map(|slot| Slots::ids(cx, slot))
        .collect();
        let panes = SidebarPanes::all(cx).into_iter().map(|p| p.id).collect();
        let mut window_actions = super::window_actions::ids(cx);
        // Each adds handlers for its own actions only: the order between
        // features does not matter.
        window_actions.sort_unstable();
        Registered {
            commands,
            keys,
            slots,
            panes,
            window_actions,
        }
    })
}

/// `shell::init`'s modules set up the same app run backwards (G20): no
/// module counts on running after another, so a new one can go anywhere in
/// the list. If this fails, a module takes something another registers
/// (the same command id, key, slot order or pane order), or needs its
/// store: give it its own, or have it make what it needs.
#[test]
fn modules_set_up_the_same_in_any_order() {
    let forward = registered(super::MODULES);
    let mut backwards = super::MODULES.to_vec();
    backwards.reverse();
    let backwards = registered(&backwards);
    assert!(forward.commands.len() > 50, "the modules ran");
    assert_eq!(forward.commands, backwards.commands, "commands");
    assert_eq!(forward.keys, backwards.keys, "the winning keys");
    assert_eq!(forward.slots, backwards.slots, "slots");
    assert_eq!(forward.panes, backwards.panes, "sidebar panes");
    assert_eq!(forward.window_actions, backwards.window_actions);
}

/// What must come before `shell::init` says so when it comes after.
#[test]
#[should_panic(expected = "workspace::init must come before shell::init")]
fn the_workspaces_after_the_shell_fail_loudly() {
    let cx = TestAppContext::single();
    cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        super::init(cx);
        crate::workspace::init(None, cx);
    });
}

#[test]
#[should_panic(expected = "daemon::init must come before shell::init")]
fn the_daemon_after_the_shell_fails_loudly() {
    let tmp = tempfile::tempdir().unwrap();
    let cx = TestAppContext::single();
    cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        super::init(cx);
        let paths = coqo_client::DaemonPaths::at(tmp.path().join("run"));
        let mut config = crate::daemon::DaemonConfig::at(paths);
        config.spawn = false;
        crate::daemon::init(config, cx);
    });
}

#[test]
#[should_panic(expected = "shell::init needs coqo_ui::init first")]
fn the_shell_before_the_ui_fails_loudly() {
    let cx = TestAppContext::single();
    cx.update(super::init);
}

/// Sidebar panes with titles as long as the sidebar's tabs get.
fn register_long_panes(h: &mut Harness, mods: &[(&str, &str)]) {
    h.cx.update(|cx| {
        for (ix, (id, title)) in mods.iter().enumerate() {
            SidebarPanes::register(
                cx,
                SidebarPane::new(*id, *title, 100 + ix as i32, |_, _, cx| {
                    cx.new(|_| EmptyPane).into()
                })
                .from_mod(),
            );
        }
    });
}

#[test]
fn a_narrow_sidebar_moves_mod_panes_into_more_and_keeps_core_titles_whole() {
    let mut h = open(Appearance::Dark);
    register_long_panes(
        &mut h,
        &[("mod:a:recent", "Recent"), ("mod:a:other", "Other things")],
    );
    // Drag the sidebar to its narrowest.
    let from = h.bounds("sidebar-handle").center();
    h.drag(from, point(px(20.), from.y));
    h.frame(|_, _| ());
    assert_eq!(h.bounds("sidebar").size.width, px(180.));
    let sidebar = h.bounds("sidebar");
    let core = ["files", "search", "questions", "git"];
    let strip: Vec<_> = h.frame(|window, _| {
        let tabs: Vec<_> = core
            .iter()
            .filter(|id| window.try_find(format!("sidebar-{id}")).is_some())
            .copied()
            .collect();
        for id in &tabs {
            // Tabs do not shrink: a visible one has its whole title, and is
            // inside the sidebar.
            let tab = window.find(format!("sidebar-{id}")).bounds();
            assert!(
                tab.right() <= sidebar.right(),
                "{id} {tab:?} leaves {sidebar:?}"
            );
        }
        // The active pane has its tab; mod panes wait in More.
        assert!(tabs.contains(&"files"));
        assert!(window.try_find("sidebar-mod:a:recent").is_none());
        assert!(window.try_find("sidebar-more").is_some());
        tabs
    });
    let content = h.bounds("sidebar-files-pane");

    // More floats over the content: nothing under it moves, and it holds
    // every pane that has no tab.
    h.frame(|window, cx| window.click("sidebar-more", cx));
    h.frame(|window, _| {
        for id in core.iter().filter(|id| !strip.contains(id)) {
            assert!(window.find(format!("sidebar-more-{id}")).visible(), "{id}");
        }
        assert!(window.find("sidebar-more-mod:a:recent").visible());
        assert!(window.find("sidebar-more-mod:a:other").visible());
        assert!(
            window.find("sidebar-more-list").bounds().top()
                >= window.find("sidebar-more").bounds().bottom()
        );
    });
    assert_eq!(h.bounds("sidebar-files-pane"), content);

    // Picking one gives it a tab, the active pane always being in the strip.
    h.frame(|window, cx| window.click("sidebar-more-mod:a:recent", cx));
    h.frame(|window, _| {
        assert!(window.find("sidebar-mod:a:recent").visible());
        assert!(window.try_find("sidebar-more-list").is_none());
    });

    // Widening the sidebar brings the panes back out of More.
    let from = h.bounds("sidebar-handle").center();
    h.drag(from, point(from.x + px(340.), from.y));
    h.frame(|window, _| {
        assert!(window.find("sidebar-git").visible());
        assert!(window.find("sidebar-mod:a:recent").visible());
    });
}
