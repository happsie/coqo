// SPDX-License-Identifier: Apache-2.0

//! `DockEvent::TabShown` and `Dock::open_saved_tab` (#1231): a window that
//! draws another dock hears when something shows a tab in this one, and
//! whether the user asked, and a saved tab moves from one layout into
//! another without doubling.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{AppContext as _, Context, IntoElement, Render, SharedString, Window, div};
use serde_json::{Value, json};

use super::{scroll_tests::open, *};

/// A tab keyed by its name, so a second one with the same name is the
/// same tab.
struct Keyed(SharedString);

impl Render for Keyed {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl TabItem for Keyed {
    fn kind(&self) -> SharedString {
        "keyed".into()
    }
    fn title(&self, _: &gpui_kit::App) -> SharedString {
        self.0.clone()
    }
    fn key(&self, _: &gpui_kit::App) -> Option<SharedString> {
        Some(self.0.clone())
    }
    fn save(&self, _: &gpui_kit::App) -> Value {
        json!({ "name": self.0.to_string() })
    }
}

#[test]
fn a_saved_tab_opens_once_and_every_show_is_heard() {
    let (mut cx, window, dock) = open();
    cx.update(|cx| {
        register_tab_kind(cx, "keyed", |state, _, cx| {
            let name = state.get("name")?.as_str()?.to_owned();
            Some(AnyTab::new(cx.new(|_| Keyed(name.into()))))
        })
    });
    let heard: Rc<RefCell<Vec<DockEvent>>> = Rc::default();
    let _events = cx.update(|cx| {
        let heard = heard.clone();
        cx.subscribe(&dock, move |_, event: &DockEvent, _| {
            heard.borrow_mut().push(*event)
        })
    });
    let shown = |heard: &Rc<RefCell<Vec<DockEvent>>>| -> Vec<TabId> {
        heard
            .borrow()
            .iter()
            .filter_map(|e| match e {
                DockEvent::TabShown { tab, background } => {
                    assert!(!background, "nothing was marked background");
                    Some(*tab)
                }
                DockEvent::LayoutChanged => None,
            })
            .collect()
    };

    let open_saved = |cx: &mut gpui_kit::TestAppContext, state: Value| {
        window
            .update(cx, |_, window, app| {
                dock.update(app, |d, cx| d.open_saved_tab("keyed", &state, window, cx))
            })
            .expect("window")
    };
    let a = open_saved(&mut cx, json!({ "name": "a" })).expect("built");
    let b = open_saved(&mut cx, json!({ "name": "b" })).expect("built");
    // Already open: that one is shown, not a second.
    let again = open_saved(&mut cx, json!({ "name": "a" })).expect("built");
    assert_eq!(again, a);
    assert_eq!(cx.read(|cx| dock.read(cx).tree().tabs().len()), 2);
    // A state its builder declines opens nothing; an unknown kind keeps
    // its state in a placeholder.
    assert_eq!(open_saved(&mut cx, json!({})), None);
    let missing = window
        .update(&mut cx, |_, window, app| {
            dock.update(app, |d, cx| {
                d.open_saved_tab("gone", &json!({ "x": 1 }), window, cx)
            })
        })
        .expect("window")
        .expect("a placeholder");
    cx.run_until_parked();
    assert_eq!(shown(&heard), vec![a, b, a, missing]);

    // Bringing a tab forward is heard too, also the one in front.
    window
        .update(&mut cx, |_, window, app| {
            dock.update(app, |d, cx| {
                d.activate_tab(b, window, cx);
                d.activate_tab(b, window, cx);
            })
        })
        .expect("window");
    cx.run_until_parked();
    assert_eq!(shown(&heard), vec![a, b, a, missing, b, b]);
}

#[test]
fn a_tab_shown_in_the_background_says_so() {
    let (mut cx, window, dock) = open();
    let heard: Rc<RefCell<Vec<DockEvent>>> = Rc::default();
    let _events = cx.update(|cx| {
        let heard = heard.clone();
        cx.subscribe(&dock, move |_, event: &DockEvent, _| {
            heard.borrow_mut().push(*event)
        })
    });
    let open_keyed = |cx: &mut gpui_kit::TestAppContext, name: &'static str| {
        window
            .update(cx, |_, window, app| {
                let tab = AnyTab::new(app.new(|_| Keyed(name.into())));
                dock.update(app, |d, cx| d.open_tab(tab, window, cx))
            })
            .expect("window")
    };
    let mine = open_keyed(&mut cx, "mine");
    cx.update(|cx| dock.update(cx, |d, _| d.set_background(true)));
    let agents = open_keyed(&mut cx, "agents");
    window
        .update(&mut cx, |_, window, app| {
            dock.update(app, |d, cx| d.activate_tab(mine, window, cx))
        })
        .expect("window");
    cx.update(|cx| dock.update(cx, |d, _| d.set_background(false)));
    window
        .update(&mut cx, |_, window, app| {
            dock.update(app, |d, cx| d.activate_tab(agents, window, cx))
        })
        .expect("window");
    cx.run_until_parked();
    let shown: Vec<(TabId, bool)> = heard
        .borrow()
        .iter()
        .filter_map(|e| match e {
            DockEvent::TabShown { tab, background } => Some((*tab, *background)),
            DockEvent::LayoutChanged => None,
        })
        .collect();
    assert_eq!(
        shown,
        vec![(mine, false), (agents, true), (mine, true), (agents, false)]
    );
}
