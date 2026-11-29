// SPDX-License-Identifier: Apache-2.0

//! The palette's symbol mode in a workbench window against a real `coqod`
//! (#301): `@` lists the workspace's definitions, fuzzy-ranked with their
//! kind and container; Enter opens the file at the symbol.

use coqo_ui::widgets::Icon;

use super::finder::FIND_FILE_KEY;
use super::finder_tests::open_ui;
use crate::test_support::{Fixture, write};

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
