// SPDX-License-Identifier: Apache-2.0

//! Switching worktrees (#1355): the switch draws the new worktree's tabs
//! in its first frame, as they were, not built again and drawn loading
//! first. Without a daemon: [`Workspaces::open_for_tests`] answers the
//! switch as the daemon would.

use std::{cell::Cell, rc::Rc};

use coqo_protocol::methods::workspace::{RootId, WorkspaceId, WorkspaceInfo, WorkspaceRoot};
use coqo_ui::{
    Appearance,
    dock::{AnyTab, TabItem, register_tab_kind, store::LayoutStore as _, store::MemoryLayoutStore},
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, InteractiveElement as _,
        IntoElement, ParentElement as _, Point, Render, SharedString, Styled as _, Window,
        WindowBounds, WindowOptions, div, px, size,
    },
    serde_json::{Value, json},
    test::{TestAppContext, TestWindowExt as _},
    widgets::TestSupportExt as _,
};

use super::{DEFAULT_WORKSPACE, Shell};
use crate::workspace;

/// A tab that, like a file, loads what it shows after it is built: it
/// draws "loading" until a task it starts has run.
struct SlowTab {
    name: String,
    loaded: bool,
}

impl SlowTab {
    fn new(name: String, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            this.update(cx, |this, cx| {
                this.loaded = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            name,
            loaded: false,
        }
    }
}

impl TabItem for SlowTab {
    fn kind(&self) -> SharedString {
        "slow".into()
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

impl Render for SlowTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let id = if self.loaded {
            format!("slow-loaded-{}", self.name)
        } else {
            format!("slow-loading-{}", self.name)
        };
        div()
            .id(SharedString::from(id))
            .test_support()
            .size_full()
            .child(self.name.clone())
    }
}

struct Harness {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    store: Rc<MemoryLayoutStore>,
    /// How many tabs the `slow` kind's builder built.
    built: Rc<Cell<usize>>,
}

fn open() -> Harness {
    let cx = TestAppContext::single();
    let store = Rc::new(MemoryLayoutStore::default());
    let built = Rc::new(Cell::new(0));
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        workspace::init(None, cx);
        super::init(cx);
        let count = built.clone();
        register_tab_kind(cx, "slow", move |state, _, cx| {
            let name = state.get("name")?.as_str()?.to_owned();
            count.set(count.get() + 1);
            Some(AnyTab::new(cx.new(|cx| SlowTab::new(name, cx))))
        });
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1440.), px(900.)),
            })),
            ..Default::default()
        };
        let store = store.clone();
        coqo_ui::open_window(options, cx, |window, cx| {
            cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx))
        })
        .expect("open shell window")
    });
    Harness {
        cx,
        window,
        shell,
        store,
        built,
    }
}

/// A worktree's workspace, `ws-<ix>`.
fn worktree(ix: i64) -> WorkspaceInfo {
    let path = format!("/home/you/code/shop-worktrees/wt-{ix}");
    WorkspaceInfo {
        id: WorkspaceId(format!("ws-{ix}")),
        name: format!("wt-{ix}"),
        roots: vec![WorkspaceRoot {
            id: RootId(0),
            path,
            name: format!("wt-{ix}"),
        }],
        created_at: ix,
        last_opened_at: ix,
        open: true,
        project: None,
        rail_position: None,
        home: false,
        color: None,
        icon: None,
    }
}

impl Harness {
    /// Switch the window to `info`, as the daemon's answer to a click on
    /// the strip does. No frame is drawn and no task runs.
    fn switch_to(&mut self, info: WorkspaceInfo) {
        let workspaces = self.cx.read(|cx| self.shell.read(cx).workspaces().clone());
        self.cx
            .update(|cx| workspaces.update(cx, |w, cx| w.open_for_tests(info, cx)));
    }

    /// Open a `slow` tab named `name` in the window's dock, and let it load.
    fn open_slow(&mut self, name: &str) {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        let name = name.to_owned();
        self.cx
            .update_window(self.window, |_, window, cx| {
                let tab = AnyTab::new(cx.new(|cx| SlowTab::new(name, cx)));
                dock.update(cx, |d, cx| d.open_tab(tab, window, cx));
            })
            .unwrap();
        self.settle();
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.frame(|_, _| ());
    }

    fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    /// The titles of the dock's tabs, in order.
    fn titles(&mut self) -> Vec<String> {
        self.cx.read(|cx| {
            let dock = self.shell.read(cx).dock().read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter_map(|t| Some(dock.tab(t.id)?.title(cx).to_string()))
                .collect()
        })
    }
}

/// Switching back to a worktree draws its tabs as they were in the very
/// first frame: the same tabs, loaded, not built again from the saved
/// layout and drawn loading until they load once more (#1355).
#[test]
fn switching_back_draws_the_worktrees_tabs_at_once() {
    let mut h = open();
    h.switch_to(worktree(1));
    h.open_slow("a.rs");
    h.open_slow("b.rs");
    let first_dock = h.cx.read(|cx| h.shell.read(cx).dock().clone());
    h.switch_to(worktree(2));
    h.settle();
    h.open_slow("c.rs");
    assert_eq!(h.titles(), ["c.rs"]);

    let built = h.built.get();
    h.switch_to(worktree(1));
    // The first frame after the switch: worktree 1's tabs, loaded.
    h.frame(|window, _| {
        assert!(window.try_find("slow-loaded-b.rs").is_some());
        assert!(window.try_find("slow-loading-b.rs").is_none());
        assert!(window.try_find("slow-loaded-c.rs").is_none());
    });
    assert_eq!(h.titles(), ["a.rs", "b.rs"]);
    assert_eq!(h.built.get(), built, "no tab was built again");
    let dock = h.cx.read(|cx| h.shell.read(cx).dock().clone());
    assert_eq!(dock, first_dock);

    // And back to worktree 2, the same way.
    h.switch_to(worktree(2));
    h.frame(|window, _| {
        assert!(window.try_find("slow-loaded-c.rs").is_some());
        assert!(window.try_find("slow-loading-c.rs").is_none());
    });
    assert_eq!(h.built.get(), built);
}

/// A kept dock that no longer holds what the worktree's saved layout says
/// (another window showed the worktree since and changed its tabs) is not
/// shown: the newer layout is built.
#[test]
fn a_layout_changed_elsewhere_is_built_again() {
    let mut h = open();
    h.switch_to(worktree(1));
    h.open_slow("a.rs");
    h.switch_to(worktree(2));
    h.settle();

    // Another window saved worktree 1 with another tab.
    let mut layout = h.store.load("ws-1").unwrap().expect("saved");
    h.cx.update_window(h.window, |_, window, cx| {
        let dock = cx.new(coqo_ui::dock::Dock::new);
        let tab = AnyTab::new(cx.new(|cx| SlowTab::new("z.rs".into(), cx)));
        dock.update(cx, |d, cx| d.open_tab(tab, window, cx));
        layout.dock = dock.read(cx).snapshot(cx);
    })
    .unwrap();
    h.store.save("ws-1", &layout).unwrap();

    h.switch_to(worktree(1));
    h.settle();
    assert_eq!(h.titles(), ["z.rs"]);
}

/// The window keeps the docks of the worktrees it showed last, not of
/// every one it ever showed.
#[test]
fn the_kept_docks_are_few() {
    let mut h = open();
    for ix in 1..=(crate::workspace::KEPT_WORKSPACES as i64 + 3) {
        h.switch_to(worktree(ix));
        h.settle();
    }
    let kept = h.cx.read(|cx| h.shell.read(cx).kept_docks().len());
    assert_eq!(kept, crate::workspace::KEPT_WORKSPACES);
}

// ---- Agents and Settings are places (#1358) --------------------------------

impl Harness {
    fn dispatch(&mut self, action: Box<dyn coqo_ui::gpui::Action>) {
        self.frame(|window, cx| window.dispatch_action(action, cx));
        self.settle();
    }

    fn place(&mut self) -> Option<crate::workspace::WindowPlace> {
        self.cx
            .read(|cx| self.shell.read(cx).workspaces().read(cx).place())
    }

    fn shows(&mut self, id: &'static str) -> bool {
        self.frame(|window, _| window.try_find(id).is_some())
    }

    /// The kinds of the tabs in workspace `key`'s saved layout.
    fn saved_kinds(&mut self, key: &str) -> Vec<String> {
        self.cx
            .update(|cx| self.shell.update(cx, |s, cx| s.save_now(cx)));
        let layout = self.store.load(key).unwrap().expect("saved");
        coqo_ui::dock::PaneTree::from_root(layout.dock)
            .tabs()
            .into_iter()
            .map(|t| t.kind.clone())
            .collect()
    }

    /// Go back to the worktree the window had, as a click on its project
    /// on the rail does.
    fn back_to_worktree(&mut self) {
        let workspaces = self.cx.read(|cx| self.shell.read(cx).workspaces().clone());
        let id = self
            .cx
            .read(|cx| workspaces.read(cx).current().unwrap().id.clone());
        self.cx
            .update(|cx| workspaces.update(cx, |w, cx| w.switch_to(id, cx)));
    }
}

/// The agents overview and Settings take over the window as Pull requests
/// does: the strip names them, the sidebar is gone, one panel with no tabs
/// fills the row. Neither adds a tab to the worktree or to its saved
/// layout, and the way back shows the worktree's tabs as they were.
#[test]
fn agents_and_settings_are_places_with_no_tabs() {
    use crate::{settings::page, workspace::WindowPlace};
    let mut h = open();
    h.switch_to(worktree(1));
    h.open_slow("a.rs");
    assert!(h.shows("sidebar"));

    h.dispatch(Box::new(crate::agents::ShowAgents));
    assert_eq!(h.place(), Some(WindowPlace::Agents));
    assert!(h.shows("agents-header"));
    assert!(h.shows("place-view"));
    assert!(h.shows("agents-overview"));
    assert!(h.shows("commands-button"), "the window's controls stay");
    assert!(!h.shows("sidebar"));
    assert!(!h.shows("slow-loaded-a.rs"));
    let focus = h.cx.read(|cx| {
        let view = h.shell.read(cx).agents_view().unwrap().clone();
        coqo_ui::gpui::Focusable::focus_handle(view.read(cx), cx)
    });
    assert!(h.frame(|window, cx| focus.contains_focused(window, cx)));
    assert_eq!(h.titles(), ["a.rs"]);
    assert_eq!(h.saved_kinds("ws-1"), ["slow"]);

    // Settings at a page, from the Agents place.
    h.dispatch(Box::new(page::OpenSettingsAt {
        section: page::KEYBOARD_PAGE.into(),
    }));
    assert_eq!(h.place(), Some(WindowPlace::Settings));
    assert!(h.shows("settings-header"));
    assert!(!h.shows("agents-header"));
    let selected = h.cx.read(|cx| {
        let view = h.shell.read(cx).settings_view().unwrap().clone();
        view.read(cx).selected(cx)
    });
    assert_eq!(selected.as_deref(), Some(page::KEYBOARD_PAGE));
    assert_eq!(h.titles(), ["a.rs"]);
    assert_eq!(h.saved_kinds("ws-1"), ["slow"]);

    // Back to the worktree: its tabs at once, the sidebar again.
    h.back_to_worktree();
    h.frame(|window, _| {
        assert!(window.try_find("slow-loaded-a.rs").is_some());
        assert!(window.try_find("place-view").is_none());
        assert!(window.try_find("settings-header").is_none());
    });
    assert_eq!(h.place(), None);
    assert!(h.shows("sidebar"));
}

/// A layout saved while Agents and Settings were tabs loads without them:
/// the tabs are dropped, the rest stays, and the layout is saved so.
#[test]
fn an_old_layouts_agents_and_settings_tabs_are_dropped() {
    let mut h = open();
    // A layout with a file tab, the agents overview and Settings.
    let layout =
        h.cx.update_window(h.window, |_, window, cx| {
            let dock = cx.new(coqo_ui::dock::Dock::new);
            for name in ["a.rs", "agents", "settings"] {
                let tab = AnyTab::new(cx.new(|cx| SlowTab::new(name.into(), cx)));
                dock.update(cx, |d, cx| d.open_tab(tab, window, cx));
            }
            let mut value = coqo_ui::serde_json::to_value(dock.read(cx).snapshot(cx)).unwrap();
            retag(&mut value);
            coqo_ui::serde_json::from_value(value).unwrap()
        })
        .unwrap();
    h.switch_to(worktree(1));
    h.settle();
    let mut saved = h.cx.read(|cx| h.shell.read(cx).layout(cx));
    saved.dock = layout;
    h.store.save("ws-2", &saved).unwrap();

    h.switch_to(worktree(2));
    h.settle();
    assert_eq!(h.titles(), ["a.rs"]);
    assert_eq!(h.saved_kinds("ws-2"), ["slow"]);
}

/// Give the tabs named `agents` and `settings` those kinds, as a layout
/// saved before #1358 has them.
fn retag(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let name = map
                .get("state")
                .and_then(|s| s.get("name"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(name) = name.filter(|n| n == "agents" || n == "settings") {
                map.insert("kind".into(), Value::String(name));
                map.insert("state".into(), Value::Null);
            }
            map.values_mut().for_each(retag);
        }
        Value::Array(items) => items.iter_mut().for_each(retag),
        _ => {}
    }
}
