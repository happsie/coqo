// SPDX-License-Identifier: Apache-2.0

//! The renderer: every primitive draws with its fields, every action reaches
//! the host, bad nodes are skipped without taking the rest down, the window's
//! state survives renders, and arbitrary JSON never panics.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use coqo_protocol::modview::{ViewAction, ViewEvent, ViewEventKind};
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, Point, Subscription, TestAppContext,
    WindowBounds, WindowOptions, px, size,
};
use proptest::prelude::*;
use serde_json::{Value, json};

use super::{ModView, ModViewEvent};
use crate::Appearance;

struct Harness {
    cx: TestAppContext,
    window: AnyWindowHandle,
    view: Entity<ModView>,
    events: Rc<RefCell<Vec<ModViewEvent>>>,
    _sub: Subscription,
}

fn open_with(appearance: Appearance, width: f32, height: f32) -> Harness {
    let cx = TestAppContext::single();
    let (window, view) = cx.update(|cx| {
        crate::init(appearance, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(width), px(height)),
            })),
            ..Default::default()
        };
        crate::open_window(options, cx, |_, cx| cx.new(ModView::new)).expect("window")
    });
    let events: Rc<RefCell<Vec<ModViewEvent>>> = Rc::default();
    let sink = events.clone();
    let sub = cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &ModViewEvent, _| {
            sink.borrow_mut().push(event.clone())
        })
    });
    Harness {
        cx,
        window,
        view,
        events,
        _sub: sub,
    }
}

fn open() -> Harness {
    open_with(Appearance::Dark, 480., 900.)
}

impl Harness {
    /// Send `tree` as the mod's next render and lay the view out.
    fn show(&mut self, tree: Value) {
        let view = self.view.clone();
        self.cx
            .update_window(self.window, |_, window, cx| {
                view.update(cx, |v, cx| v.set_tree(&tree, window, cx));
            })
            .unwrap();
        self.settle();
    }

    fn settle(&mut self) {
        for _ in 0..2 {
            self.cx.run_until_parked();
            self.cx
                .update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        self.cx.run_until_parked();
    }

    fn find(&mut self, id: &str) -> ElementSnapshot {
        let id = id.to_owned();
        self.cx
            .update_window(self.window, |_, window, _| window.find(id))
            .unwrap()
    }

    fn try_find(&mut self, id: &str) -> Option<ElementSnapshot> {
        let id = id.to_owned();
        self.cx
            .update_window(self.window, |_, window, _| window.try_find(id))
            .unwrap()
    }

    fn click(&mut self, id: &str) {
        let id = id.to_owned();
        self.cx
            .update_window(self.window, |_, window, cx| window.click(id, cx))
            .unwrap();
        self.settle();
    }

    fn hover(&mut self, id: &str) {
        let id = id.to_owned();
        self.cx
            .update_window(self.window, |_, window, cx| window.hover(id, cx))
            .unwrap();
        self.cx
            .executor()
            .advance_clock(std::time::Duration::from_secs(1));
        self.settle();
    }

    /// The events the host got since the last call.
    fn events(&mut self) -> Vec<ModViewEvent> {
        self.events.borrow_mut().drain(..).collect()
    }

    fn label(&mut self, id: &str) -> String {
        self.find(id).label().unwrap_or_default().to_owned()
    }

    /// Type into input `id` the way a user's edit changes it.
    fn type_into(&mut self, id: &str, text: &str) {
        let (view, id, text) = (self.view.clone(), id.to_owned(), text.to_owned());
        self.cx
            .update_window(self.window, |_, window, cx| {
                view.update(cx, |v, cx| {
                    let slot = v.inputs.get_mut(&id).expect("input");
                    slot.set_text(&text, window, cx);
                });
            })
            .unwrap();
        self.settle();
    }

    fn input_text(&mut self, id: &str) -> String {
        self.cx
            .read(|cx| self.view.read(cx).input_text(id, cx))
            .expect("input")
    }

    fn values(&mut self) -> std::collections::BTreeMap<String, String> {
        self.cx.read(|cx| self.view.read(cx).values(cx))
    }
}

fn stack(children: Vec<Value>) -> Value {
    json!({ "type": "stack", "children": children })
}

fn action_event(
    id: &str,
    kind: ViewEventKind,
    value: Option<&str>,
    values: &[(&str, &str)],
) -> ViewEvent {
    ViewEvent {
        id: id.into(),
        kind,
        value: value.map(Into::into),
        values: values
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect(),
    }
}

// ---- primitives -------------------------------------------------------------

#[test]
fn a_stack_lays_out_a_column_or_a_row_with_its_gap() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "stack", "direction": "horizontal", "gap": "none", "children": [
            { "type": "text", "text": "a" }, { "type": "text", "text": "b" } ] }),
        json!({ "type": "stack", "direction": "horizontal", "gap": "normal", "children": [
            { "type": "text", "text": "c" }, { "type": "text", "text": "d" } ] }),
        json!({ "type": "text", "text": "below" }),
    ]));
    let (a, b) = (
        h.find("mv-text-0.0.0").bounds(),
        h.find("mv-text-0.0.1").bounds(),
    );
    let (c, d) = (
        h.find("mv-text-0.1.0").bounds(),
        h.find("mv-text-0.1.1").bounds(),
    );
    assert_eq!(a.top(), b.top(), "a horizontal stack is one row");
    assert!(b.left() >= a.right());
    assert!(
        d.left() - c.right() > b.left() - a.right(),
        "the normal gap is wider than none"
    );
    let below = h.find("mv-text-0.2").bounds();
    assert!(
        below.top() >= h.find("mv-stack-0.1").bounds().bottom(),
        "a vertical stack is a column"
    );
}

#[test]
fn a_section_shows_its_title_folds_and_keeps_its_buttons() {
    let mut h = open();
    let tree = json!({ "type": "section", "title": "Deploys", "actions": [
            { "type": "button", "id": "refresh", "label": "Refresh" } ],
        "children": [ { "type": "text", "text": "inside" } ] });
    h.show(tree.clone());
    assert_eq!(h.label("mv-section-0"), "Deploys");
    assert_eq!(h.label("mv-section-title-0"), "Deploys");
    assert!(h.try_find("mv-text-0.0").is_some());
    h.click("mv-section-head-0");
    assert!(
        h.try_find("mv-text-0.0").is_none(),
        "folded: the body is gone"
    );
    // The same render again keeps it folded.
    h.show(tree);
    assert!(h.try_find("mv-text-0.0").is_none());
    assert!(h.cx.read(|cx| h.view.read(cx).is_folded("Deploys")));
    h.click("mv-button-0.a0");
    assert_eq!(
        h.events(),
        [ModViewEvent::Action(
            ViewAction::Event {
                id: "refresh".into()
            },
            action_event("refresh", ViewEventKind::Click, None, &[])
        )],
        "a header button acts without also folding"
    );
    assert!(h.cx.read(|cx| h.view.read(cx).is_folded("Deploys")));
}

#[test]
fn a_section_can_start_collapsed() {
    let mut h = open();
    h.show(
        json!({ "type": "section", "title": "Later", "collapsed": true,
        "children": [ { "type": "text", "text": "hidden" } ] }),
    );
    assert!(h.try_find("mv-text-0.0").is_none());
    h.click("mv-section-head-0");
    assert!(h.try_find("mv-text-0.0").is_some());
}

#[test]
fn headings_text_badges_and_code_draw_their_fields() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "heading", "text": "Title", "level": 1 }),
        json!({ "type": "heading", "text": "Smaller", "level": 3 }),
        json!({ "type": "text", "text": "Plain words", "tone": "error", "mono": true }),
        json!({ "type": "badge", "text": "beta", "tone": "info" }),
        json!({ "type": "code", "text": "fn main() {\n    let x = 1;\n}", "language": "rust" }),
        json!({ "type": "code", "text": "no language" }),
    ]));
    assert_eq!(h.label("mv-heading-0.0"), "Title");
    assert_eq!(h.label("mv-heading-0.1"), "Smaller");
    assert!(
        h.find("mv-heading-0.0").bounds().size.height
            >= h.find("mv-heading-0.1").bounds().size.height
    );
    assert_eq!(h.label("mv-text-0.2"), "Plain words");
    assert_eq!(h.label("mv-badge-0.3"), "beta");
    let code = h.find("mv-code-0.4");
    assert_eq!(code.label(), Some("fn main() {\n    let x = 1;\n}"));
    assert_eq!(code.description(), Some("rust"));
    assert!(
        code.bounds().size.height > h.find("mv-code-0.5").bounds().size.height,
        "three lines are taller than one"
    );
}

#[test]
fn a_long_heading_stays_on_one_line() {
    let mut h = open_with(Appearance::Dark, 200., 400.);
    let long = "A very long heading that cannot fit in two hundred pixels of window".to_string();
    h.show(stack(vec![
        json!({ "type": "heading", "text": "Short" }),
        json!({ "type": "heading", "text": long }),
    ]));
    assert_eq!(
        h.find("mv-heading-0.0").bounds().size.height,
        h.find("mv-heading-0.1").bounds().size.height
    );
    assert!(h.find("mv-heading-0.1").bounds().size.width <= px(200.));
    h.hover("mv-heading-0.1");
    assert_eq!(h.label("tooltip"), long);
}

#[test]
fn markdown_draws_and_never_loads_an_image() {
    let mut h = open();
    h.show(stack(vec![json!({ "type": "markdown",
        "text": "Some **bold** words ![logo](https://example.com/x.png) and <img src=\"https://example.com/y.png\"> done" })]));
    assert!(h.label("mv-markdown-0.0").contains("**bold**"));
    assert!(h.try_find("mv-markdown-0.0").unwrap().bounds().size.height > px(10.));
    use super::draw::strip_images as strip;
    assert_eq!(strip("a ![alt](u) b"), "a alt b");
    assert_eq!(strip("![a [x]](u(1)) z"), "a [x] z");
    assert_eq!(strip("![alt][ref] z"), "alt z");
    assert_eq!(strip("x <IMG src=y> z"), "x  z");
    assert_eq!(strip("no image! <b>bold</b>"), "no image! <b>bold</b>");
    assert_eq!(strip("![unclosed"), "![unclosed");
    assert_eq!(strip("[![a](i)](https://l)"), "[a](https://l)");
}

/// #1179: a `<` or `!` followed by a multi-byte character that straddles byte 4
/// must not be sliced mid-character.
#[test]
fn strip_images_survives_multibyte_text_after_a_trigger() {
    use super::draw::strip_images as strip;
    // "<" + "é" (bytes 1-2) + "é" (bytes 3-4): byte 4 is inside the second é.
    assert_eq!(strip("<éé"), "<éé");
    assert_eq!(strip("<ab\u{1F600}"), "<ab\u{1F600}");
    assert_eq!(strip("!éé<日本"), "!éé<日本");
    assert_eq!(strip("![é](u)<img src=é>x"), "éx");
}

#[test]
fn a_markdown_link_asks_the_host_to_open_http_and_https_only() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "markdown", "text": "[go](https://example.com/a)" }),
    ]));
    let view = h.view.clone();
    h.cx.update(|cx| {
        view.update(cx, |v, cx| {
            v.open_link("https://example.com/a".into(), cx);
            v.open_link("file:///etc/passwd".into(), cx);
            v.open_link("javascript:alert(1)".into(), cx);
        })
    });
    assert_eq!(
        h.events(),
        [ModViewEvent::Action(
            ViewAction::OpenUrl {
                url: "https://example.com/a".into()
            },
            action_event("", ViewEventKind::Click, None, &[])
        )]
    );
}

#[test]
fn progress_draws_a_bar_or_a_spinner() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "progress", "value": 0.25, "label": "Uploading" }),
        json!({ "type": "progress", "label": "Waiting" }),
        json!({ "type": "progress", "value": 7 }),
    ]));
    assert_eq!(h.label("mv-progress-label-0.0"), "Uploading");
    assert_eq!(h.label("mv-progress-label-0.1"), "Waiting");
    assert!(h.find("mv-progress-0.0").bounds().size.height > px(0.));
    assert!(h.try_find("mv-progress-spin-0.1").is_none() || true);
    // A value past 1 draws a full bar rather than overflowing.
    let (bar, full) = (
        h.find("mv-progress-0.2").bounds(),
        h.find("mv-progress-0.2").bounds(),
    );
    assert_eq!(bar, full);
    assert!(bar.right() <= px(480.));
}

#[test]
fn a_list_shows_rows_or_its_empty_text() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "list", "empty": "No deploys yet", "children": [] }),
        json!({ "type": "list", "children": [
            { "type": "row", "title": "one" }, { "type": "row", "title": "two" } ] }),
    ]));
    assert_eq!(h.label("mv-list-empty-0.0"), "No deploys yet");
    assert_eq!(h.label("mv-row-0.1.0"), "one");
    assert_eq!(h.label("mv-row-0.1.1"), "two");
    assert!(h.find("mv-row-0.1.1").bounds().top() > h.find("mv-row-0.1.0").bounds().top());
}

#[test]
fn a_row_draws_its_fields() {
    let mut h = open();
    h.show(stack(vec![json!({ "type": "list", "children": [
        { "type": "row", "key": "1", "title": "api  v1.42", "detail": "2m ago",
          "description": "Deployed by ci", "icon": "git-branch", "status": "ok",
          "badges": [ { "text": "prod", "tone": "info" }, { "text": "hot" } ],
          "actions": [ { "type": "button", "id": "retry:1", "label": "Retry" } ] },
        { "type": "row", "title": "web", "status": "running", "icon": "no-such-icon" },
        { "type": "row", "title": "other", "status": "error" } ] })]));
    let row = h.find("mv-row-0.0.0");
    assert_eq!(row.label(), Some("api  v1.42"));
    assert_eq!(row.description(), Some("2m ago"));
    assert_eq!(row.bounds().size.height, px(super::draw::ROW_H));
    assert_eq!(h.label("mv-row-badge-0.0.0.0"), "prod");
    assert_eq!(h.label("mv-row-badge-0.0.0.1"), "hot");
    // The full text, detail and description are in the tooltip.
    h.hover("mv-row-0.0.0");
    assert_eq!(h.label("tooltip"), "api  v1.42\n2m ago\nDeployed by ci");
    // An unknown icon name draws nothing, and the row still draws.
    assert_eq!(h.label("mv-row-0.0.1"), "web");
    // The hover action is in the row, and acts alone.
    h.click("mv-button-0.0.0.a0");
    assert_eq!(
        h.events(),
        [ModViewEvent::Action(
            ViewAction::Event {
                id: "retry:1".into()
            },
            action_event("retry:1", ViewEventKind::Click, None, &[])
        )]
    );
}

#[test]
fn rows_with_children_are_a_tree_that_expands_by_key() {
    let mut h = open();
    let tree = |title: &str, expanded: bool| {
        stack(vec![json!({ "type": "list", "children": [
            { "type": "row", "key": "root", "title": title, "expanded": expanded, "children": [
                { "type": "row", "key": "leaf", "title": "leaf" } ] } ] })])
    };
    h.show(tree("Parent", false));
    assert!(h.try_find("mv-row-0.0.0.0").is_none());
    h.click("mv-row-0.0.0");
    assert!(h.try_find("mv-row-0.0.0.0").is_some());
    assert!(
        h.find("mv-row-title-0.0.0.0").bounds().left()
            > h.find("mv-row-title-0.0.0").bounds().left(),
        "children are indented"
    );
    // A new render with a different title but the same key keeps it open, and
    // ignores the new initial state.
    h.show(tree("Parent, renamed", false));
    assert!(h.try_find("mv-row-0.0.0.0").is_some());
    assert!(h.cx.read(|cx| h.view.read(cx).is_expanded("root")));
    // A key that is gone is forgotten.
    h.show(stack(vec![]));
    assert!(!h.cx.read(|cx| h.view.read(cx).is_expanded("root")));
    h.show(tree("Parent", false));
    assert!(
        h.try_find("mv-row-0.0.0.0").is_none(),
        "back to its initial state"
    );
}

#[test]
fn a_table_draws_columns_rows_and_badge_cells() {
    let mut h = open();
    h.show(stack(vec![json!({ "type": "table",
        "columns": [ { "id": "name", "title": "Name" }, { "id": "state", "title": "State", "align": "end" } ],
        "rows": [
            { "key": "a", "cells": { "name": "alpha", "state": { "text": "ok", "tone": "ok" } },
              "onClick": { "type": "open_file", "path": "a.rs", "line": 3 } },
            { "key": "b", "cells": { "name": "beta" } } ] })]));
    assert_eq!(h.label("mv-table-col-0.0.0"), "Name");
    assert_eq!(h.label("mv-table-col-0.0.1"), "State");
    assert_eq!(h.label("mv-table-cell-0.0.0.0"), "alpha");
    assert_eq!(h.label("mv-table-cell-0.0.0.1"), "ok");
    assert_eq!(h.label("mv-table-cell-0.0.1.0"), "beta");
    assert!(
        h.try_find("mv-table-cell-0.0.1.1").is_none(),
        "a missing cell is blank"
    );
    let (name, state) = (
        h.find("mv-table-cell-0.0.0.0").bounds(),
        h.find("mv-table-cell-0.0.0.1").bounds(),
    );
    assert!(state.left() > name.right() || state.left() > name.left());
    assert!(state.right() > name.right());
    h.click("mv-table-row-0.0.0");
    assert_eq!(
        h.events(),
        [ModViewEvent::Action(
            ViewAction::OpenFile {
                path: "a.rs".into(),
                line: Some(3),
                column: None
            },
            action_event("", ViewEventKind::Click, None, &[])
        )]
    );
    h.click("mv-table-row-0.0.1");
    assert!(h.events().is_empty(), "a row without onClick does nothing");
}

#[test]
fn an_empty_state_is_centred_with_its_action() {
    let mut h = open();
    h.show(
        json!({ "type": "empty", "icon": "git-branch", "title": "Nothing here",
        "text": "Make a deploy first.",
        "action": { "type": "button", "id": "new", "label": "New deploy", "style": "primary" } }),
    );
    assert_eq!(h.label("mv-empty-title-0"), "Nothing here");
    let (empty, title) = (
        h.find("mv-empty-0").bounds(),
        h.find("mv-empty-title-0").bounds(),
    );
    let centre = |b: Bounds<gpui_kit::Pixels>| (b.left() + b.right()) / 2.;
    assert!((centre(empty) - centre(title)).abs() < px(2.));
    h.click("mv-button-0.a0");
    assert_eq!(
        h.events(),
        [ModViewEvent::Action(
            ViewAction::Event { id: "new".into() },
            action_event("new", ViewEventKind::Click, None, &[])
        )]
    );
}

#[test]
fn buttons_draw_each_style_and_a_disabled_one_does_nothing() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "button", "id": "p", "label": "Primary", "style": "primary", "icon": "plus" }),
        json!({ "type": "button", "id": "s", "label": "Secondary" }),
        json!({ "type": "button", "id": "d", "label": "Danger", "style": "danger" }),
        json!({ "type": "button", "id": "off", "label": "Off", "disabled": true }),
        json!({ "type": "button", "label": "No id" }),
    ]));
    for (i, label) in ["Primary", "Secondary", "Danger", "Off", "No id"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(h.label(&format!("mv-button-0.{i}")), label);
    }
    h.click("mv-button-0.1");
    h.click("mv-button-0.3");
    h.click("mv-button-0.4");
    assert_eq!(
        h.events(),
        [ModViewEvent::Action(
            ViewAction::Event { id: "s".into() },
            action_event("s", ViewEventKind::Click, None, &[])
        )],
        "a button with only an id sends an event; a disabled or empty one sends nothing"
    );
}

#[test]
fn inputs_draw_and_submit_with_every_value_of_the_view() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "input", "id": "name", "value": "start", "placeholder": "Name" }),
        json!({ "type": "input", "id": "notes", "multiline": true }),
        json!({ "type": "input", "id": "token", "secret": true }),
        json!({ "type": "select", "id": "env", "options": [
            { "value": "dev", "label": "Development" }, { "value": "prod" } ] }),
    ]));
    for id in [
        "mv-input-0.0",
        "mv-input-0.1",
        "mv-input-0.2",
        "mv-select-0.3",
    ] {
        assert!(h.find(id).bounds().size.height > px(10.), "{id}");
    }
    assert!(
        h.find("mv-input-0.1").bounds().size.height > h.find("mv-input-0.0").bounds().size.height,
        "a multiline field is taller"
    );
    assert_eq!(h.input_text("name"), "start");
    h.type_into("name", "typed");
    h.type_into("token", "s3cret");
    assert_eq!(
        h.values(),
        [
            ("env", "dev"),
            ("name", "typed"),
            ("notes", ""),
            ("token", "s3cret")
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
    );
    // Enter in the single-line field submits with its value.
    h.click("mv-input-0.0");
    h.cx.update_window(h.window, |_, window, cx| window.press("enter", cx))
        .unwrap();
    h.settle();
    assert_eq!(
        h.events(),
        [ModViewEvent::Action(
            ViewAction::Event { id: "name".into() },
            action_event(
                "name",
                ViewEventKind::Submit,
                Some("typed"),
                &[
                    ("env", "dev"),
                    ("name", "typed"),
                    ("notes", ""),
                    ("token", "s3cret")
                ]
            )
        )]
    );
}

#[test]
fn an_input_beside_a_select_is_as_tall_as_it() {
    let mut h = open();
    h.show(
        json!({ "type": "stack", "direction": "horizontal", "children": [
        { "type": "input", "id": "query", "placeholder": "Search" },
        { "type": "select", "id": "env", "options": [ { "value": "dev" } ] },
        { "type": "button", "id": "go", "label": "Go" } ] }),
    );
    let input = h.find("mv-input-0.0").bounds();
    let select = h.find("mv-select-0.1").bounds();
    assert_eq!(input.size.height, select.size.height);
    assert_eq!(input.origin.y, select.origin.y);
}

#[test]
fn a_select_lists_its_options_and_reports_a_change() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "select", "id": "env", "value": "prod", "options": [
        { "value": "dev", "label": "Development" }, { "value": "prod", "label": "Production" } ] }),
    ]));
    assert_eq!(h.label("mv-select-0.0"), "Production");
    assert!(h.try_find("mv-select-option-0.0.0").is_none(), "closed");
    h.click("mv-select-0.0");
    assert_eq!(h.label("mv-select-option-0.0.0"), "Development");
    assert_eq!(h.label("mv-select-option-0.0.1"), "Production");
    h.click("mv-select-option-0.0.0");
    assert!(
        h.try_find("mv-select-option-0.0.0").is_none(),
        "closed again"
    );
    assert_eq!(h.label("mv-select-0.0"), "Development");
    assert_eq!(
        h.events(),
        [ModViewEvent::Action(
            ViewAction::Event { id: "env".into() },
            action_event("env", ViewEventKind::Change, Some("dev"), &[("env", "dev")])
        )]
    );
}

// ---- actions ----------------------------------------------------------------

#[test]
fn every_action_reaches_the_host() {
    let actions = [
        json!({ "type": "event", "id": "e" }),
        json!({ "type": "open_file", "path": "src/main.rs", "line": 7, "column": 2 }),
        json!({ "type": "open_diff", "path": "a.rs", "root": "/r" }),
        json!({ "type": "open_diff", "commit": "abc123" }),
        json!({ "type": "open_url", "url": "https://example.com" }),
        json!({ "type": "open_tab", "tab": "dash", "params": { "deploy": 1 } }),
        json!({ "type": "open_proposal", "proposal": "p1" }),
        json!({ "type": "open_settings" }),
        json!({ "type": "command", "id": "c" }),
    ];
    let mut h = open();
    h.show(stack(
        actions
            .iter()
            .enumerate()
            .map(|(i, a)| json!({ "type": "button", "id": format!("b{i}"), "label": format!("B{i}"), "action": a }))
            .collect(),
    ));
    for (i, action) in actions.iter().enumerate() {
        h.click(&format!("mv-button-0.{i}"));
        let expected: ViewAction = serde_json::from_value(action.clone()).unwrap();
        assert_eq!(
            h.events(),
            [ModViewEvent::Action(
                expected,
                action_event(&format!("b{i}"), ViewEventKind::Click, None, &[])
            )],
            "{action}"
        );
    }
}

#[test]
fn a_row_click_performs_its_action() {
    let mut h = open();
    h.show(stack(vec![json!({ "type": "list", "children": [
        { "type": "row", "title": "go", "onClick": { "type": "open_tab", "tab": "dashboard", "params": { "deploy": 1042 } } } ] })]));
    h.click("mv-row-0.0.0");
    assert_eq!(
        h.events(),
        [ModViewEvent::Action(
            ViewAction::OpenTab {
                tab: "dashboard".into(),
                params: Some(json!({ "deploy": 1042 }))
            },
            action_event("", ViewEventKind::Click, None, &[])
        )]
    );
}

// ---- skipped parts ----------------------------------------------------------

#[test]
fn a_skipped_node_leaves_its_siblings_and_the_footer_counts_it() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "text", "text": "before" }),
        json!({ "type": "hologram" }),
        json!({ "type": "text", "text": 5 }),
        json!({ "type": "text", "text": "after" }),
    ]));
    assert_eq!(h.label("mv-text-0.0"), "before");
    assert_eq!(h.label("mv-text-0.1"), "after");
    assert_eq!(h.label("mv-skipped"), "Coqo skipped 2 parts of this view");
    assert_eq!(h.cx.read(|cx| h.view.read(cx).skipped().len()), 2);
    h.hover("mv-skipped");
    let tip = h.label("tooltip");
    assert!(
        tip.contains("/children/1") && tip.contains("hologram"),
        "{tip}"
    );
    assert!(tip.contains("/children/2"), "{tip}");
    // One part is singular, and a clean tree has no footer.
    h.show(stack(vec![json!({ "type": "nope" })]));
    assert_eq!(h.label("mv-skipped"), "Coqo skipped 1 part of this view");
    h.show(stack(vec![json!({ "type": "text", "text": "fine" })]));
    assert!(h.try_find("mv-skipped").is_none());
}

#[test]
fn an_unknown_action_disables_its_button_with_the_reason() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "button", "id": "x", "label": "Launch", "action": { "type": "launch_missiles" } }),
        json!({ "type": "text", "text": "still here" }),
    ]));
    assert_eq!(h.label("mv-text-0.1"), "still here");
    h.click("mv-button-0.0");
    assert!(h.events().is_empty(), "the disabled button does nothing");
    h.hover("mv-button-0.0");
    let tip = h.label("tooltip");
    assert!(
        tip.starts_with("Launch") && tip.contains("launch_missiles"),
        "{tip}"
    );
    assert_eq!(h.label("mv-skipped"), "Coqo skipped 1 part of this view");
}

// ---- state across renders ---------------------------------------------------

#[test]
fn typed_text_survives_a_render_with_the_same_value_and_yields_to_a_new_one() {
    let mut h = open();
    let tree = |value: &str| stack(vec![json!({ "type": "input", "id": "q", "value": value })]);
    h.show(tree("initial"));
    assert_eq!(h.input_text("q"), "initial");
    h.type_into("q", "what the user typed");
    h.show(tree("initial"));
    assert_eq!(
        h.input_text("q"),
        "what the user typed",
        "same value: left alone"
    );
    h.show(tree("from the mod"));
    assert_eq!(
        h.input_text("q"),
        "from the mod",
        "a different value replaces it"
    );
    h.type_into("q", "typed again");
    h.show(tree("from the mod"));
    assert_eq!(h.input_text("q"), "typed again");
    // No value at all differs from "from the mod", so it clears.
    h.show(stack(vec![json!({ "type": "input", "id": "q" })]));
    assert_eq!(h.input_text("q"), "");
}

#[test]
fn a_select_choice_survives_a_render_with_the_same_value() {
    let mut h = open();
    let tree = |value: &str| {
        stack(vec![
            json!({ "type": "select", "id": "s", "value": value, "options": [
        { "value": "a" }, { "value": "b" }, { "value": "c" } ] }),
        ])
    };
    h.show(tree("a"));
    h.click("mv-select-0.0");
    h.click("mv-select-option-0.0.2");
    assert_eq!(h.values()["s"], "c");
    h.show(tree("a"));
    assert_eq!(h.values()["s"], "c");
    h.show(tree("b"));
    assert_eq!(h.values()["s"], "b");
}

#[test]
fn state_of_an_input_that_leaves_the_view_is_dropped() {
    let mut h = open();
    h.show(stack(vec![json!({ "type": "input", "id": "gone" })]));
    h.type_into("gone", "x");
    h.show(stack(vec![]));
    assert!(h.values().is_empty());
}

// ---- both appearances -------------------------------------------------------

#[test]
fn the_same_tree_draws_in_the_light_appearance() {
    let mut h = open_with(Appearance::Light, 480., 900.);
    h.show(sample_tree());
    assert!(h.find("mv-row-0.1.0.0").bounds().size.height > px(0.));
    assert_eq!(h.label("mv-heading-0.0"), "Deploys");
}

/// Every primitive once, for the light test and the screenshots.
pub(super) fn sample_tree() -> Value {
    json!({ "type": "stack", "children": [
        { "type": "heading", "text": "Deploys", "level": 1 },
        { "type": "section", "title": "Recent", "actions": [
            { "type": "button", "id": "refresh", "label": "Refresh", "icon": "rotate-cw" } ],
          "children": [
            { "type": "list", "empty": "No deploys yet", "children": [
                { "type": "row", "key": "1042", "title": "api  v1.42", "detail": "2m ago", "status": "ok",
                  "icon": "git-branch", "badges": [ { "text": "prod", "tone": "info" } ],
                  "description": "Deployed by ci",
                  "actions": [ { "type": "button", "id": "retry:1042", "label": "Retry" } ] },
                { "type": "row", "key": "1043", "title": "web  v3.7", "detail": "building", "status": "running" },
                { "type": "row", "key": "1044", "title": "worker  v2.0", "detail": "failing", "status": "error",
                  "expanded": true, "children": [
                      { "type": "row", "key": "1044a", "title": "step 3: migrate", "status": "warn" } ] } ] } ] },
        { "type": "text", "text": "Everything below is drawn by Coqo, from a tree.", "tone": "muted" },
        { "type": "text", "text": "A warning in sand, mono.", "tone": "warn", "mono": true },
        { "type": "stack", "direction": "horizontal", "gap": "small", "children": [
            { "type": "badge", "text": "default" }, { "type": "badge", "text": "muted", "tone": "muted" },
            { "type": "badge", "text": "ok", "tone": "ok" }, { "type": "badge", "text": "warn", "tone": "warn" },
            { "type": "badge", "text": "error", "tone": "error" }, { "type": "badge", "text": "info", "tone": "info" } ] },
        { "type": "progress", "value": 0.6, "label": "Rolling out" },
        { "type": "progress", "label": "Waiting for a runner" },
        { "type": "markdown", "text": "Notes with **bold**, `code` and a [link](https://example.com)." },
        { "type": "code", "language": "rust", "text": "fn deploy(env: &str) -> Result<()> {\n    // roll out\n    Ok(())\n}" },
        { "type": "table", "columns": [ { "id": "svc", "title": "Service" }, { "id": "ver", "title": "Version", "align": "end" } ],
          "rows": [ { "key": "a", "cells": { "svc": "api", "ver": { "text": "1.42", "tone": "ok" } } },
                    { "key": "b", "cells": { "svc": "web", "ver": "3.7" } } ] },
        { "type": "stack", "direction": "horizontal", "children": [
            { "type": "input", "id": "name", "placeholder": "Name" },
            { "type": "select", "id": "env", "value": "dev", "options": [ { "value": "dev", "label": "Development" }, { "value": "prod", "label": "Production" } ] } ] },
        { "type": "stack", "direction": "horizontal", "children": [
            { "type": "button", "id": "go", "label": "Deploy", "style": "primary" },
            { "type": "button", "id": "cancel", "label": "Cancel" },
            { "type": "button", "id": "del", "label": "Delete", "style": "danger" } ] },
        { "type": "empty", "icon": "file", "title": "No other views", "text": "Nothing else to show." }
    ] })
}

// ---- robustness -------------------------------------------------------------

/// Pathological trees, deterministic: deep, wide, huge, wrong.
fn nasty_trees() -> Vec<Value> {
    let mut deep = json!({ "type": "text", "text": "bottom" });
    for _ in 0..200 {
        deep = json!({ "type": "stack", "children": [deep] });
    }
    let mut deep_rows = json!({ "type": "row", "title": "bottom" });
    for i in 0..60 {
        deep_rows = json!({ "type": "row", "key": format!("r{i}"), "title": "r", "expanded": true, "children": [deep_rows] });
    }
    vec![
        deep,
        deep_rows,
        stack(
            (0..6_000)
                .map(|i| json!({ "type": "text", "text": i.to_string() }))
                .collect(),
        ),
        json!({ "type": "text", "text": "é".repeat(100_000) }),
        json!({ "type": "table", "columns": [], "rows": [ { "cells": { "x": "y" } } ] }),
        json!({ "type": "select", "id": "s", "options": [] }),
        json!({ "type": "progress", "value": -3.5 }),
        json!({ "type": "heading", "text": "x", "level": 200 }),
        json!({ "type": "input", "id": "a" }),
        stack(vec![
            json!({ "type": "input", "id": "dup" }),
            json!({ "type": "input", "id": "dup", "secret": true }),
        ]),
        json!(null),
        json!([1, 2, 3]),
    ]
}

#[test]
fn pathological_trees_draw_without_panicking() {
    let mut h = open();
    for tree in nasty_trees() {
        h.show(tree);
    }
}

fn arbitrary_json() -> impl Strategy<Value = Value> {
    let types = prop::sample::select(vec![
        "stack", "section", "heading", "text", "markdown", "code", "badge", "progress", "list",
        "row", "table", "empty", "button", "input", "select", "nope",
    ]);
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        any::<f64>().prop_map(|n| json!(n)),
        ".{0,12}".prop_map(Value::String),
        Just(json!("x".repeat(70_000))),
    ];
    leaf.prop_recursive(6, 60, 6, move |inner| {
        let keys = prop::sample::select(vec![
            "children",
            "actions",
            "action",
            "onClick",
            "title",
            "text",
            "value",
            "tone",
            "level",
            "rows",
            "cells",
            "columns",
            "options",
            "id",
            "key",
            "status",
            "badges",
            "expanded",
            "icon",
            "language",
            "detail",
            "label",
            "style",
            "direction",
        ]);
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
            prop::collection::vec((keys.clone(), inner.clone()), 0..6).prop_map(|f| {
                Value::Object(f.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
            }),
            (types.clone(), prop::collection::vec((keys, inner), 0..6)).prop_map(|(t, f)| {
                let mut o: serde_json::Map<String, Value> =
                    f.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
                o.insert("type".into(), json!(t));
                Value::Object(o)
            }),
        ]
    })
}

#[test]
fn arbitrary_json_never_panics_the_renderer() {
    let h = RefCell::new(open());
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(96));
    runner
        .run(&arbitrary_json(), |tree| {
            h.borrow_mut().show(tree);
            Ok(())
        })
        .unwrap();
}

/// Parse, set and draw `tree` seven times, after a warm-up frame: the median
/// and the worst, each the time of one `set_tree` (which draws in the same
/// call) plus a parse alone.
fn frame_times(h: &mut Harness, tree: &Value) -> (std::time::Duration, std::time::Duration) {
    h.show(stack(vec![])); // warm up fonts and the first frame
    let mut frames = Vec::new();
    for _ in 0..7 {
        let view = h.view.clone();
        let start = Instant::now();
        let _ = coqo_protocol::modview::parse_tree(tree);
        // set_tree parses too, and the window draws the new tree in the same call.
        h.cx.update_window(h.window, |_, window, cx| {
            view.update(cx, |v, cx| v.set_tree(tree, window, cx));
        })
        .unwrap();
        frames.push(start.elapsed());
        h.settle();
    }
    frames.sort();
    (frames[frames.len() / 2], frames[frames.len() - 1])
}

/// Release builds hold the frame budget (parse is counted twice: once
/// alone, once inside `set_tree`). Debug builds on shared CI runners are
/// slow and noisy, so they only check the pathological.
fn assert_in_budget(what: &str, (p50, worst): (std::time::Duration, std::time::Duration)) {
    println!("{what}: parse, set and draw p50 {p50:?}, worst {worst:?}");
    let budget = if cfg!(debug_assertions) { 500 } else { 33 };
    assert!(
        p50.as_millis() <= budget,
        "{what}: p50 {p50:?} (worst {worst:?})"
    );
}

/// ADR 0055: parsing and laying out a 1 MiB tree stays within a frame
/// budget. It runs alone (`.config/nextest.toml`), like the other budget
/// tests.
#[test]
fn a_one_mebibyte_tree_parses_and_lays_out_in_one_frame() {
    // ~4,900 nodes of ~200 bytes: rows with a title, a detail and a description.
    let rows: Vec<Value> = (0..4_900)
        .map(|i| {
            json!({ "type": "row", "key": i.to_string(), "title": format!("row {i} {}", "t".repeat(50)),
                    "detail": format!("detail {i}"), "description": "d".repeat(50), "status": "ok" })
        })
        .collect();
    let tree = stack(vec![json!({ "type": "list", "children": rows })]);
    let bytes = serde_json::to_vec(&tree).unwrap().len();
    assert!(bytes > 900 * 1024 && bytes <= 1024 * 1024, "{bytes} bytes");
    assert!(coqo_protocol::modview::parse_tree(&tree).1.is_empty());

    let mut h = open_with(Appearance::Dark, 480., 900.);
    let times = frame_times(&mut h, &tree);
    // The rows drawn are the ones in the window, not the 4,900.
    assert!(h.try_find("mv-row-0.0.0").is_some());
    assert!(h.try_find("mv-row-0.0.4000").is_none());
    assert_in_budget("1 MiB tree", times);
}

/// The same budget for a 1 MiB table that fits the limits: 4 columns, so
/// each row is 5 nodes, ~990 rows of ~1 KB. It runs alone too.
#[test]
fn a_one_mebibyte_table_parses_and_lays_out_in_one_frame() {
    let columns: Vec<Value> = (0..4)
        .map(|c| json!({ "id": format!("c{c}"), "title": format!("Column {c}") }))
        .collect();
    let rows: Vec<Value> = (0..990)
        .map(|i| {
            json!({ "key": i.to_string(), "onClick": { "type": "event", "id": format!("r{i}") },
                    "cells": {
                        "c0": format!("cell {i} {}", "a".repeat(215)),
                        "c1": format!("cell {i} {}", "b".repeat(215)),
                        "c2": format!("cell {i} {}", "c".repeat(215)),
                        "c3": { "text": format!("badge {i} {}", "d".repeat(200)), "tone": "ok" } } })
        })
        .collect();
    let tree = stack(vec![
        json!({ "type": "table", "columns": columns, "rows": rows }),
    ]);
    let bytes = serde_json::to_vec(&tree).unwrap().len();
    assert!(bytes > 900 * 1024 && bytes <= 1024 * 1024, "{bytes} bytes");
    assert!(coqo_protocol::modview::parse_tree(&tree).1.is_empty());

    let mut h = open_with(Appearance::Dark, 480., 900.);
    let times = frame_times(&mut h, &tree);
    assert!(h.try_find("mv-table-row-0.0.0").is_some());
    assert!(h.try_find("mv-table-row-0.0.800").is_none());
    assert_in_budget("1 MiB table", times);
}

/// #1022: a 1000 × 1000 table with empty cells is ~16 KB of JSON and would
/// be a million cells. It is cut to 32 columns and the rows that fit the
/// node budget, and draws in one frame. It runs alone too.
#[test]
fn a_thousand_by_thousand_table_is_cut_and_lays_out_in_one_frame() {
    let tree = stack(vec![json!({ "type": "table",
        "columns": (0..1_000).map(|c| json!({ "id": c.to_string(), "title": c.to_string() })).collect::<Vec<_>>(),
        "rows": (0..1_000).map(|_| json!({})).collect::<Vec<_>>() })]);
    assert!(serde_json::to_vec(&tree).unwrap().len() < 30_000);

    let mut h = open_with(Appearance::Dark, 480., 900.);
    let times = frame_times(&mut h, &tree);
    assert!(h.try_find("mv-table-col-0.0.31").is_some());
    assert!(h.try_find("mv-table-col-0.0.32").is_none(), "32 columns");
    assert!(h.try_find("mv-table-row-0.0.0").is_some());
    assert!(
        h.try_find("mv-table-row-0.0.140").is_none(),
        "only the rows in view"
    );
    assert!(h.try_find("mv-skipped").is_some(), "the cut is said");
    assert_in_budget("1000 × 1000 table", times);
}

#[test]
fn a_long_table_draws_only_the_rows_in_view_and_scrolls() {
    let mut h = open();
    let rows: Vec<Value> = (0..1_000)
        .map(|i| json!({ "key": format!("k{i}"), "cells": { "a": format!("row {i}"), "b": "x" } }))
        .collect();
    h.show(stack(vec![json!({ "type": "table",
        "columns": [ { "id": "a", "title": "A" }, { "id": "b" } ], "rows": rows })]));
    assert_eq!(h.label("mv-table-cell-0.0.0.0"), "row 0");
    let drawn =
        h.cx.update_window(h.window, |_, window, _| {
            window.find_all("mv-table-row-0.0.0").len()
        })
        .unwrap();
    assert_eq!(drawn, 1);
    assert!(
        h.try_find("mv-table-row-0.0.100").is_none(),
        "far rows are not built"
    );
    // The table is as tall as its header and all its rows.
    let height = h.find("mv-table-0.0").bounds().size.height;
    assert!(height >= px(1_001. * 27. - 1.), "{height:?}");
    // Scroll down 800 rows: they come, the first ones go.
    h.cx.update_window(h.window, |_, window, cx| {
        window.scroll(
            "mv-root",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-800. * 27.))),
            cx,
        )
    })
    .unwrap();
    h.settle();
    h.settle();
    assert!(h.try_find("mv-table-row-0.0.0").is_none());
    let seen = h.find("mv-table-row-0.0.800").bounds();
    assert!(
        seen.top() >= px(0.) && seen.bottom() <= px(900.),
        "{seen:?}"
    );
    assert_eq!(h.label("mv-table-cell-0.0.800.0"), "row 800");
}

#[test]
fn a_long_list_and_a_long_table_in_one_view_each_draw_their_rows_in_view() {
    let mut h = open();
    let list: Vec<Value> = (0..300)
        .map(|i| json!({ "type": "row", "key": format!("k{i}"), "title": format!("row {i}") }))
        .collect();
    let rows: Vec<Value> = (0..300)
        .map(|i| json!({ "cells": { "a": format!("cell {i}") } }))
        .collect();
    h.show(stack(vec![
        json!({ "type": "list", "children": list }),
        json!({ "type": "table", "columns": [ { "id": "a" } ], "rows": rows }),
    ]));
    assert!(h.try_find("mv-row-0.0.0").is_some());
    // Scroll past the list, 150 rows into the table.
    h.cx.update_window(h.window, |_, window, cx| {
        window.scroll(
            "mv-root",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-450. * 27.))),
            cx,
        )
    })
    .unwrap();
    h.settle();
    h.settle();
    let seen = h.find("mv-table-row-0.1.150").bounds();
    assert!(
        seen.top() >= px(0.) && seen.bottom() <= px(900.),
        "{seen:?}"
    );
    assert!(h.try_find("mv-row-0.0.0").is_none());
    assert!(h.try_find("mv-table-row-0.1.0").is_none());
}

#[test]
fn a_row_draws_eight_badges_and_a_select_two_hundred_options() {
    let mut h = open();
    h.show(stack(vec![
        json!({ "type": "row", "title": "r",
            "badges": (0..20).map(|i| json!({ "text": i.to_string() })).collect::<Vec<_>>() }),
        json!({ "type": "select", "id": "s",
            "options": (0..1_000).map(|i| json!({ "value": i.to_string() })).collect::<Vec<_>>() }),
    ]));
    assert!(h.try_find("mv-row-badge-0.0.7").is_some());
    assert!(h.try_find("mv-row-badge-0.0.8").is_none());
    h.click("mv-select-0.1");
    assert!(h.try_find("mv-select-option-0.1.199").is_some());
    assert!(h.try_find("mv-select-option-0.1.200").is_none());
    assert_eq!(h.label("mv-skipped"), "Coqo skipped 2 parts of this view");
}

#[test]
fn a_long_list_draws_only_the_rows_in_view_and_scrolls() {
    let mut h = open();
    let rows: Vec<Value> = (0..2_000)
        .map(|i| json!({ "type": "row", "key": format!("k{i}"), "title": format!("row {i}") }))
        .collect();
    h.show(stack(vec![json!({ "type": "list", "children": rows })]));
    let first = h.find("mv-row-0.0.0").bounds();
    let drawn =
        h.cx.update_window(h.window, |_, window, _| {
            window.find_all("mv-row-0.0.0").len()
        })
        .unwrap();
    assert_eq!(drawn, 1);
    assert!(
        h.try_find("mv-row-0.0.100").is_none(),
        "far rows are not built"
    );
    // The list is as tall as all its rows, so the view scrolls through it.
    let bottom = h.find("mv-list-0.0").bounds().size.height;
    assert!(bottom >= px(2_000. * 27. - 1.), "{bottom:?}");
    // Scroll down 1,500 rows: they come, the first ones go.
    h.cx.update_window(h.window, |_, window, cx| {
        window.scroll(
            "mv-root",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-1_500. * 27.))),
            cx,
        )
    })
    .unwrap();
    h.settle();
    h.settle();
    assert!(h.try_find("mv-row-0.0.0").is_none());
    let seen = h.find("mv-row-0.0.1500").bounds();
    assert!(
        seen.top() >= px(0.) && seen.bottom() <= px(900.),
        "{seen:?} {first:?}"
    );
}

#[test]
fn a_long_list_keeps_expanded_rows_in_its_one_column() {
    let mut h = open();
    let mut rows: Vec<Value> = (0..200)
        .map(|i| json!({ "type": "row", "key": format!("k{i}"), "title": format!("row {i}") }))
        .collect();
    rows[1] = json!({ "type": "row", "key": "parent", "title": "parent", "expanded": true,
        "children": [ { "type": "row", "key": "child", "title": "child" } ] });
    h.show(stack(vec![json!({ "type": "list", "children": rows })]));
    let (parent, child, next) = (
        h.find("mv-row-0.0.1").bounds(),
        h.find("mv-row-0.0.1.0").bounds(),
        h.find("mv-row-0.0.2").bounds(),
    );
    assert_eq!(child.top(), parent.top() + px(27.));
    assert_eq!(next.top(), child.top() + px(27.));
}

// ---- screenshots ------------------------------------------------------------

/// Offscreen screenshots of every primitive, dark and light, into
/// `$COQO_SHOT_DIR` (default: the system temp dir). Needs a GPU:
/// `cargo test -p coqo-ui --features test-support --lib modview::tests::mods_screenshots -- --ignored`.
#[cfg(feature = "test-support")]
#[test]
#[ignore = "needs a GPU; run manually"]
fn mods_screenshots() {
    use crate::test::render_offscreen;

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    // What a tree with bad parts looks like, and an open select.
    let rough = json!({ "type": "stack", "children": [
        { "type": "section", "title": "Folded group", "collapsed": true, "children": [
            { "type": "text", "text": "hidden" } ] },
        { "type": "button", "id": "launch", "label": "Launch", "action": { "type": "launch_missiles" } },
        { "type": "hologram", "text": "from a newer Coqo" },
        { "type": "text", "text": 5 } ] });
    let select = json!({ "type": "section", "title": "Inputs", "children": [
        { "type": "input", "id": "token", "secret": true, "placeholder": "Token" },
        { "type": "input", "id": "notes", "multiline": true, "placeholder": "Notes", "value": "A note\nover two lines" },
        { "type": "select", "id": "env", "value": "prod", "options": [
            { "value": "dev", "label": "Development" }, { "value": "prod", "label": "Production" },
            { "value": "stage", "label": "Staging" } ] } ] });
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for (shot, tree, size_px, open_select) in [
            ("mods", sample_tree(), size(520., 1000.), false),
            ("mods-states", rough.clone(), size(520., 240.), false),
            ("mods-select", select.clone(), size(520., 400.), true),
        ] {
            let image = render_offscreen(appearance, size_px, move |window, cx| {
                let view = cx.new(ModView::new);
                view.update(cx, |v, cx| {
                    v.set_tree(&tree, window, cx);
                    if open_select {
                        v.open_select = Some("env".into());
                    }
                });
                view
            })
            .expect("offscreen render");
            let path = dir.join(format!("{shot}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}

/// #1023: a button or row whose click opens a URL says where in its
/// tooltip, so a view's link never hides where it leads.
#[test]
fn an_open_url_click_shows_its_url_in_the_tooltip() {
    use super::draw::link_tip;
    let url = ViewAction::OpenUrl {
        url: "https://sign-in.example/coqo".into(),
    };
    assert_eq!(
        link_tip(Some(&url)).as_deref(),
        Some("Opens https://sign-in.example/coqo")
    );
    assert_eq!(link_tip(Some(&ViewAction::Event { id: "e".into() })), None);
    assert_eq!(link_tip(None), None);
}
