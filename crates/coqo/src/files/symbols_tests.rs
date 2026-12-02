// SPDX-License-Identifier: Apache-2.0

//! The palette's symbol mode in a workbench window against a real `coqod`
//! (#301): `@` lists the workspace's definitions, fuzzy-ranked with their
//! kind and container; Enter opens the file at the symbol.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use coqo_protocol::methods::{
    editor::{Position, Range},
    symbols::{self as sm, SearchResult, SymbolMatch, SymbolSource},
    syntax::SymbolKind,
    workspace::RootId,
};
use coqo_ui::widgets::Icon;

use super::finder::FIND_FILE_KEY;
use super::finder_tests::{open_ui, open_ui_at};
use crate::test_support::{Fixture, ScriptedDaemon, write};

const CHECKOUT: &str = "package shop;\n\npublic class CheckoutService {\n    private int count;\n\n    public void placeOrder(int n) {\n        count += n;\n    }\n}\n";

#[test]
fn at_finds_symbols_and_opens_them() {
    let fixture = Fixture::new();
    write(
        &fixture.project,
        "src/main/java/shop/CheckoutService.java",
        CHECKOUT,
    );
    write(
        &fixture.project,
        "target/Generated.java",
        "class GeneratedPlaceOrder {}\n",
    );
    let mut ui = open_ui(&fixture);

    ui.press(FIND_FILE_KEY);
    ui.type_text("@plord");
    let mode = ui
        .cx
        .read(|cx| ui.shell.read(cx).palette().unwrap().read(cx).mode());
    assert_eq!(mode, Some("@"));
    let first = ui.wait_for_first("placeOrder");
    assert_eq!(first.icon, Some(Icon::SquareFunction));
    assert_eq!(first.highlights, [0, 1, 5, 6, 7]);
    assert_eq!(
        first.detail.as_deref(),
        Some("in CheckoutService · src/main/java/shop/CheckoutService.java")
    );
    // Ignored folders are not indexed.
    assert_eq!(ui.items().len(), 1, "{:?}", ui.titles());

    // Enter opens the file at the method's name.
    ui.press("enter");
    assert!(!ui.palette_open());
    ui.wait_for("the symbol's line", |ui| {
        let Some(tab) = ui.active_file() else {
            return false;
        };
        let at = ui.cx.read(|cx| {
            let tab = tab.read(cx);
            (tab.path().to_owned(), tab.cursor_line(cx))
        });
        at == (
            "src/main/java/shop/CheckoutService.java".to_owned(),
            Some(5),
        )
    });

    // The mixed list (the top bar's search) has a Symbols section, with a
    // class's icon.
    let shell = ui.shell.clone();
    ui.frame(|window, cx| {
        shell.update(cx, |shell, cx| {
            shell.toggle_palette_mode("", false, window, cx)
        })
    });
    ui.settle();
    ui.type_text("CheckoutService");
    ui.wait_for("a class row", |ui| {
        ui.items()
            .iter()
            .any(|i| i.title == "CheckoutService" && i.icon == Some(Icon::Box))
    });
}

/// While the daemon answers `indexing`, the mode asks again at once, with no
/// timer of its own, and the palette's search ends with the index's answer
/// once it has caught up (#651). A timer on the UI's clock never fires in a
/// test, so with one this search never ended.
#[test]
fn a_search_ends_while_the_index_is_still_built() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    write(
        &project,
        "src/Shop.java",
        "class Shop { void placeOrder() {} }\n",
    );
    let project = project.canonicalize().unwrap();
    // How often each query was asked. The first two asks of a query are
    // answered `indexing`, with nothing found yet.
    let asks: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
    let daemon = ScriptedDaemon::start_with(tmp.path(), &[], {
        let asks = Arc::clone(&asks);
        move |router| {
            router.method::<sm::Search, _, _>(move |_, p| {
                let ask = {
                    let mut asks = asks.lock().unwrap();
                    let n = asks.entry(p.query.clone()).or_default();
                    *n += 1;
                    *n
                };
                async move {
                    if ask <= 2 {
                        return Ok(SearchResult {
                            indexing: true,
                            ..SearchResult::default()
                        });
                    }
                    Ok(SearchResult {
                        symbols: vec![SymbolMatch {
                            name: "placeOrder".into(),
                            kind: SymbolKind::Method,
                            container: vec!["Shop".into()],
                            root: RootId(0),
                            path: "src/Shop.java".into(),
                            language: "java".into(),
                            range: Range::new(Position::new(0, 18), Position::new(0, 28)),
                            start_line: 0,
                            end_line: 0,
                            score: 100,
                            positions: vec![0, 1, 5, 6, 7],
                            source: SymbolSource::Index,
                        }],
                        total: 1,
                        files: 1,
                        indexed: 2,
                        ..SearchResult::default()
                    })
                }
            })
        }
    });
    let mut ui = open_ui_at(daemon.paths.clone(), project);

    ui.press(FIND_FILE_KEY);
    // Waits until the palette's search for the text has ended.
    ui.type_text("@plord");
    assert_eq!(ui.titles(), ["placeOrder"]);
    assert_eq!(asks.lock().unwrap().get("plord"), Some(&3));
}
