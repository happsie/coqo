// SPDX-License-Identifier: Apache-2.0

//! Breadcrumbs and the outline panel (#194), headless: an editor with the
//! `coqo-syntax` fixtures, no daemon.

// `&[a..a]` is a list of one cursor here, not a mistaken range literal.
#![allow(clippy::single_range_in_vec_init)]

use std::{cell::Cell, rc::Rc};

use coqo_ui::{
    Appearance,
    editor::CodeEditor,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, IntoElement,
        ParentElement as _, Point, Render, Styled as _, Subscription, Window, WindowBounds,
        WindowOptions, div, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::navigation::{Breadcrumbs, OutlinePanel, OutlineToggled};

const RUST: &str = include_str!("../../../syntax/tests/fixtures/sample.rs");
const JAVA: &str = include_str!("../../../syntax/tests/fixtures/Sample.java");
const KOTLIN: &str = include_str!("../../../syntax/tests/fixtures/Sample.kt");
const TS: &str = include_str!("../../../syntax/tests/fixtures/sample.ts");
const TSX: &str = include_str!("../../../syntax/tests/fixtures/sample.tsx");
const JS: &str = include_str!("../../../syntax/tests/fixtures/sample.js");
const GO: &str = include_str!("../../../syntax/tests/fixtures/sample.go");
const PHP: &str = include_str!("../../../syntax/tests/fixtures/sample.php");

struct Host {
    editor: Entity<CodeEditor>,
    crumbs: Entity<Breadcrumbs>,
    outline: Entity<OutlinePanel>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.crumbs.clone())
            .child(
                div()
                    .flex_1()
                    .flex()
                    .child(div().flex_1().child(self.editor.clone()))
                    .child(self.outline.clone()),
            )
    }
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    host: Entity<Host>,
    text: String,
    toggled: Rc<Cell<usize>>,
    _toggle: Subscription,
}

fn open(path: &str, text: &str) -> Ui {
    let cx = TestAppContext::single();
    let (path, owned) = (path.to_owned(), text.to_owned());
    let (window, host) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1200.), px(700.)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            let editor = cx.new(|cx| {
                let mut editor = CodeEditor::new(owned.clone(), window, cx);
                editor.set_language(coqo_ui::editor::language_for(&path, &owned), cx);
                editor
            });
            let crumbs = cx.new(|cx| Breadcrumbs::new(editor.clone(), path.clone(), cx));
            let outline = cx.new(|cx| OutlinePanel::new(editor.clone(), window, cx));
            cx.new(|_| Host {
                editor,
                crumbs,
                outline,
            })
        })
        .expect("open window")
    });
    let toggled = Rc::new(Cell::new(0));
    let sink = toggled.clone();
    let crumbs = cx.read(|cx| host.read(cx).crumbs.clone());
    let toggle = cx.update(|cx| {
        cx.subscribe(&crumbs, move |_, _: &OutlineToggled, _| {
            sink.set(sink.get() + 1)
        })
    });
    let mut ui = Ui {
        cx,
        window,
        host,
        text: text.to_owned(),
        toggled,
        _toggle: toggle,
    };
    ui.frame(|_, _| ());
    ui
}

impl Ui {
    fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx.run_until_parked();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    fn editor(&self) -> Entity<CodeEditor> {
        self.cx.read(|cx| self.host.read(cx).editor.clone())
    }

    fn crumbs(&self) -> Entity<Breadcrumbs> {
        self.cx.read(|cx| self.host.read(cx).crumbs.clone())
    }

    fn outline(&self) -> Entity<OutlinePanel> {
        self.cx.read(|cx| self.host.read(cx).outline.clone())
    }

    /// Put the cursor at the start of the first `needle`.
    fn cursor_at(&mut self, needle: &str) {
        let at = self
            .text
            .find(needle)
            .unwrap_or_else(|| panic!("no {needle}"));
        let editor = self.editor();
        self.cx.update(|cx| {
            editor.update(cx, |editor, cx| editor.set_selections(&[at..at], cx));
        });
        self.frame(|_, _| ());
    }

    fn cursor(&mut self) -> usize {
        let editor = self.editor();
        self.cx.read(|cx| editor.read(cx).selections(cx)[0].start)
    }

    fn labels(&mut self) -> Vec<String> {
        let crumbs = self.crumbs();
        self.cx.read(|cx| crumbs.read(cx).labels())
    }

    /// The outline's rows, indented by depth.
    fn rows(&mut self) -> Vec<String> {
        let outline = self.outline();
        self.cx.read(|cx| {
            outline
                .read(cx)
                .shown(cx)
                .iter()
                .map(|r| format!("{}{}", "  ".repeat(r.depth), r.symbol.name))
                .collect()
        })
    }

    fn click(&mut self, id: (&'static str, usize)) {
        self.frame(|window, cx| window.click(id, cx));
        self.frame(|_, _| ());
    }

    fn filter(&mut self, text: &str) {
        let outline = self.outline();
        self.cx
            .update_window(self.window, |_, window, cx| {
                outline.update(cx, |outline, cx| outline.set_filter(text, window, cx))
            })
            .unwrap();
        self.frame(|_, _| ());
    }
}

#[test]
fn breadcrumbs_follow_the_cursor() {
    let mut ui = open("src/shapes.rs", RUST);
    // The path only: no symbol around the top of the file.
    ui.cursor_at("use ");
    assert_eq!(ui.labels(), ["src", "shapes.rs"]);
    // Inside `impl Shape for Circle`'s `area`, in `mod shapes`.
    ui.cursor_at("self.radius");
    assert_eq!(
        ui.labels(),
        ["src", "shapes.rs", "shapes", "Circle", "area"]
    );
    ui.cursor_at("fn main");
    assert_eq!(ui.labels(), ["src", "shapes.rs", "main"]);
}

#[test]
fn breadcrumbs_follow_remote_edits() {
    let mut ui = open("src/shapes.rs", RUST);
    ui.cursor_at("fn main");
    assert_eq!(ui.labels().last().map(String::as_str), Some("main"));
    // A remote edit renames `main`: the crumb follows without a cursor move.
    let editor = ui.editor();
    let at = ui.text.find("fn main").unwrap() + 3;
    ui.cx
        .update_window(ui.window, |_, window, cx| {
            editor.update(cx, |editor, cx| {
                editor.apply_remote_edits(&[(at..at + 4, "start".to_owned())], window, cx)
            });
        })
        .unwrap();
    ui.frame(|_, _| ());
    assert_eq!(ui.labels().last().map(String::as_str), Some("start"));
}

#[test]
fn a_crumb_opens_its_siblings_and_jumps() {
    let mut ui = open("Sample.java", JAVA);
    ui.cursor_at("return \"Hello");
    assert_eq!(ui.labels(), ["Sample.java", "Sample", "greet"]);
    // `greet` is the second symbol crumb.
    let crumbs = ui.crumbs();
    let siblings = ui.cx.read(|cx| crumbs.read(cx).siblings(1, cx));
    let names: Vec<&str> = siblings.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "LIMIT", "name", "Sample", "greet", "Listener", "Mode", "Point"
        ]
    );
    ui.click(("crumb", 1));
    let mode = siblings.iter().position(|s| s.name == "Mode").unwrap();
    ui.click(("crumb-item", mode));
    assert_eq!(ui.cursor(), siblings[mode].name_range.start);
    assert_eq!(ui.labels(), ["Sample.java", "Sample", "Mode"]);
}

#[test]
fn the_outline_lists_symbols_per_language_and_jumps() {
    // (path, text, the rows it starts with, a row to click)
    let cases: [(&str, &str, &[&str], &str); 8] = [
        (
            "a.rs",
            RUST,
            &["MAX", "NAME", "shapes", "  Shape"],
            "Circle",
        ),
        (
            "Sample.java",
            JAVA,
            &["Sample", "  LIMIT", "  name", "  Sample", "  greet"],
            "Listener",
        ),
        (
            "Sample.kt",
            KOTLIN,
            &["LIMIT", "greeting", "Shape", "  area", "Circle"],
            "Registry",
        ),
        (
            "a.ts",
            TS,
            &["Shape", "  area", "  name", "Id", "Direction"],
            "Geometry",
        ),
        ("a.tsx", TSX, &["Props", "  title", "Card", "List"], "List"),
        (
            "a.js",
            JS,
            &["LIMIT", "Counter", "  count", "  constructor"],
            "shout",
        ),
        (
            "a.go",
            GO,
            &["Limit", "greeting", "Shape", "  Area", "Circle", "  Radius"],
            "Describe",
        ),
        (
            "a.php",
            PHP,
            &["Shop\\Checkout", "CheckoutService", "  LIMIT", "  $cart"],
            "checkout",
        ),
    ];
    for (path, text, start, click) in cases {
        let mut ui = open(path, text);
        let rows = ui.rows();
        let start: Vec<String> = start.iter().map(|s| s.to_string()).collect();
        assert!(rows.starts_with(&start), "{path}: {rows:?}");
        let ix = rows
            .iter()
            .position(|r| r.trim() == click)
            .unwrap_or_else(|| panic!("{path}: no row {click}: {rows:?}"));
        ui.click(("outline-row", ix));
        let outline = ui.outline();
        let at = ui
            .cx
            .read(|cx| outline.read(cx).shown(cx)[ix].symbol.name_range.start);
        assert_eq!(ui.cursor(), at, "{path}");
        assert_eq!(&text[at..at + click.len()], click, "{path}");
    }
}

#[test]
fn the_outline_follows_the_cursor_and_filters() {
    let mut ui = open("a.rs", RUST);
    let outline = ui.outline();
    ui.cursor_at("fn main");
    let rows = ui.rows();
    let active = ui.cx.read(|cx| outline.read(cx).active()).expect("a row");
    assert_eq!(rows[active].trim(), "main");
    // The innermost symbol around the cursor: the method, not its impl.
    ui.cursor_at("self.radius");
    let active = ui.cx.read(|cx| outline.read(cx).active()).expect("a row");
    assert_eq!(rows[active], "    area");

    ui.filter("circ");
    assert_eq!(ui.rows(), ["Circle", "Circle"]);
    ui.filter("zzz");
    assert!(ui.rows().is_empty());
    assert!(ui.frame(|window, _| window.try_find("outline-empty").is_some()));
    ui.filter("");
    assert_eq!(ui.rows().len(), rows.len());
}

#[test]
fn the_outline_follows_typing() {
    let mut ui = open("a.rs", "fn one() {}\n");
    assert_eq!(ui.rows(), ["one"]);
    let editor = ui.editor();
    ui.cursor_at("fn one");
    ui.cx
        .update_window(ui.window, |_, window, cx| {
            editor.update(cx, |editor, cx| {
                editor.type_text("fn zero() {}\n", window, cx)
            })
        })
        .unwrap();
    ui.frame(|_, _| ());
    assert_eq!(ui.rows(), ["zero", "one"]);
}

#[test]
fn the_toggle_is_offered_only_for_languages_with_symbols() {
    let mut ui = open("a.rs", RUST);
    ui.frame(|window, cx| window.click("outline-toggle", cx));
    assert_eq!(ui.toggled.get(), 1);
    let mut plain = open("notes.txt", "hello\n");
    assert!(
        plain
            .frame(|window, _| window.try_find("outline-toggle"))
            .is_none()
    );
    assert_eq!(plain.labels(), ["notes.txt"]);
}
