// SPDX-License-Identifier: Apache-2.0

//! Completion and signature help in a file tab (#504), against a real
//! `coqod` with #47's scripted language server as Kotlin's (the harness of
//! `codenav::tests`).
//!
//! The mock completes `alpha` (resolved lazily: documentation and an
//! auto-import `import alpha`), `beta` (a snippet) and `gamma`; its trigger
//! character is `.`; completing the word `slow` takes five seconds unless
//! cancelled; its signature help is `fn add(a: i32, b: i32)` with `b`
//! active.

use std::time::{Duration, Instant};

use coqo_ui::{
    editor::CodeEditor,
    gpui::{Entity, Keystroke},
};

use super::editor::FileEditor;
use crate::{
    codenav::tests::{Ui, open_ui, turn_kotlin_on},
    test_support::write,
};

const SHOP: &str = "val alphabet = 1\nfun main() {\n    \n}\n";
const PATH: &str = "src/main/kotlin/Shop.kt";

/// `Shop.kt` open with Kotlin on, the cursor on the empty line.
fn shop() -> (Ui, Entity<FileEditor>, Entity<CodeEditor>) {
    let mut ui = open_ui();
    write(&ui.fixture.project, PATH, SHOP);
    turn_kotlin_on(&mut ui);
    let tab = ui.open(PATH);
    let editor = ui.code(&tab).unwrap();
    ui.wait_for("the language server's completions", |ui| {
        ui.cx.read(|cx| editor.read(cx).has_assist())
    });
    let at = SHOP.find("    \n").unwrap() + 4;
    ui.put_cursor(&tab, at);
    (ui, tab, editor)
}

fn type_text(ui: &mut Ui, editor: &Entity<CodeEditor>, text: &str) {
    for ch in text.chars() {
        let s = ch.to_string();
        ui.frame(|window, cx| editor.update(cx, |e, cx| e.type_text(&s, window, cx)));
    }
}

fn press(ui: &mut Ui, keys: &'static str) {
    ui.frame(|window, cx| window.dispatch_keystroke(Keystroke::parse(keys).unwrap(), cx));
}

fn rows(ui: &mut Ui, editor: &Entity<CodeEditor>) -> Vec<(String, bool)> {
    ui.cx.read(|cx| editor.read(cx).completion_rows())
}

fn text(ui: &mut Ui, editor: &Entity<CodeEditor>) -> String {
    ui.cx.read(|cx| editor.read(cx).text(cx))
}

fn row(label: &str, word: bool) -> (String, bool) {
    (label.to_owned(), word)
}

#[test]
fn server_items_resolve_and_accept_with_their_auto_import_then_undo_together() {
    let (mut ui, _tab, editor) = shop();
    type_text(&mut ui, &editor, "a");
    ui.wait_for("the server's items", |ui| {
        rows(ui, &editor).iter().any(|(l, w)| l == "alpha" && !w)
    });
    assert_eq!(
        rows(&mut ui, &editor),
        [row("alpha", false), row("beta", false), row("gamma", false)]
    );
    // On to `al`: the list filters, and the words follow, labelled.
    type_text(&mut ui, &editor, "l");
    ui.wait_for("the words", |ui| {
        rows(ui, &editor) == [row("alpha", false), row("alphabet", true)]
    });
    // The selected item is resolved for its documentation.
    ui.wait_for("alpha's documentation", |ui| {
        ui.cx.read(|cx| {
            editor
                .read(cx)
                .selected_completion()
                .and_then(|i| i.documentation.as_ref())
                .is_some_and(|d| d.text == "alpha docs")
        })
    });
    press(&mut ui, "enter");
    ui.wait_for("the accepted item", |ui| {
        text(ui, &editor) == "import alpha\nval alphabet = 1\nfun main() {\n    alpha\n}\n"
    });
    // One undo takes back the name and its import.
    press(
        &mut ui,
        if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        },
    );
    ui.wait_for("the undo", |ui| {
        text(ui, &editor) == "val alphabet = 1\nfun main() {\n    al\n}\n"
    });
}

#[test]
fn newer_typing_supersedes_a_slow_request() {
    let (mut ui, _tab, editor) = shop();
    // The server sits on `slow` for five seconds…
    type_text(&mut ui, &editor, "slow");
    // …and the next word's request is answered meanwhile.
    let started = Instant::now();
    type_text(&mut ui, &editor, " a");
    ui.wait_for("the newer answer", |ui| {
        rows(ui, &editor).first() == Some(&row("alpha", false))
    });
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "waited behind the slow request: {:?}",
        started.elapsed()
    );
    assert!(
        !rows(&mut ui, &editor).iter().any(|(l, _)| l == "stale"),
        "the slow answer never shows"
    );
}

#[test]
fn a_trigger_character_lists_members_and_signature_help_shows_the_active_parameter() {
    let (mut ui, _tab, editor) = shop();
    type_text(&mut ui, &editor, "x.");
    ui.wait_for("member completion", |ui| {
        rows(ui, &editor) == [row("alpha", false), row("beta", false), row("gamma", false)]
    });
    press(&mut ui, "escape");
    assert!(rows(&mut ui, &editor).is_empty());
    // `(` is not the mock's completion trigger, but opens signature help.
    type_text(&mut ui, &editor, "add(");
    ui.wait_for("signature help", |ui| {
        ui.cx.read(|cx| editor.read(cx).signature_help().is_some())
    });
    let help = ui
        .cx
        .read(|cx| editor.read(cx).signature_help().cloned())
        .unwrap();
    assert_eq!(help.label, "fn add(a: i32, b: i32)");
    assert_eq!(&help.label[help.active.clone().unwrap()], "b: i32");
    assert!(
        rows(&mut ui, &editor).is_empty(),
        "`(` lists no completions"
    );
}

/// The real-server check: rust-analyzer on `fixtures/rust-workspace`, through
/// the daemon and a file tab. Member completion after `.`, and a flyimport
/// (`HashSet`) whose `use` comes with the accepted item. Run it with
/// `COQO_TEST_RUST_ANALYZER=/path/to/rust-analyzer cargo test -p coqo --
/// --ignored real_rust_analyzer`.
#[test]
#[ignore = "needs rust-analyzer (COQO_TEST_RUST_ANALYZER)"]
fn real_rust_analyzer_completes_members_and_auto_imports() {
    use coqo_protocol::methods::{intellisense as ism, settings as setm};
    use serde_json::json;

    let Some(server) = std::env::var_os("COQO_TEST_RUST_ANALYZER") else {
        eprintln!("skipped: set COQO_TEST_RUST_ANALYZER");
        return;
    };
    let mut ui = open_ui();
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/rust-workspace");
    for file in [
        "Cargo.toml",
        "Cargo.lock",
        "crates/app/Cargo.toml",
        "crates/shapes/Cargo.toml",
        "crates/app/src/main.rs",
        "crates/shapes/src/lib.rs",
    ] {
        let text = std::fs::read_to_string(fixture.join(file)).unwrap();
        write(&ui.fixture.project, file, &text);
    }
    let (workspace, _) = ui.workspace().unwrap();
    ui.fixture.daemon.with_client(async |client| {
        client
            .request::<setm::Set>(setm::SetParams {
                key: "lsp.rust-analyzer.command".into(),
                value: Some(json!(server.to_string_lossy())),
                workspace: None,
            })
            .await
            .unwrap();
        client
            .request::<ism::Set>(ism::SetParams {
                workspace,
                language: "rust".into(),
                on: true,
            })
            .await
            .unwrap();
    });
    let tab = ui.open("crates/app/src/main.rs");
    let editor = ui.code(&tab).unwrap();
    ui.wait_for("rust-analyzer's completions", |ui| {
        ui.cx.read(|cx| editor.read(cx).has_assist())
    });
    let source = text(&mut ui, &editor);
    let at = source.find("    println!").unwrap();
    ui.put_cursor(&tab, at);
    type_text(&mut ui, &editor, "circle.");
    ask_until(&mut ui, &editor, "circle's members", |rows| {
        rows.iter().any(|(l, w)| l == "radius" && !w)
    });
    let members = rows(&mut ui, &editor);
    eprintln!("members: {members:?}");
    assert!(members.iter().any(|(l, _)| l.starts_with("area")));
    press(&mut ui, "escape");
    // A flyimport: `HashSet` is not imported yet.
    type_text(&mut ui, &editor, "\n    let seen = HashSe");
    ask_until(&mut ui, &editor, "HashSet", |rows| {
        rows.iter().any(|(l, _)| l.starts_with("HashSet"))
    });
    for _ in 0..20 {
        let label = ui.cx.read(|cx| {
            editor
                .read(cx)
                .selected_completion()
                .map(|i| i.label.clone())
        });
        if label.is_some_and(|l| l.starts_with("HashSet")) {
            break;
        }
        press(&mut ui, "down");
    }
    press(&mut ui, "enter");
    ui.wait_for("HashSet and its import", |ui| {
        let t = text(ui, &editor);
        t.contains("let seen = HashSet") && (t.contains("HashSet}") || t.contains("HashSet;"))
    });
    let t = text(&mut ui, &editor);
    eprintln!("after accepting:\n{}", &t[..t.find("fn main").unwrap()]);
    // One undo takes back the name and its import.
    press(
        &mut ui,
        if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        },
    );
    ui.wait_for("the undo", |ui| {
        let t = text(ui, &editor);
        t.contains("let seen = HashSe    println!")
    });
    assert!(text(&mut ui, &editor).contains("use std::collections::HashMap;\n"));
}

/// Ask for completions at the cursor until `done` holds: a real server
/// answers nothing while it indexes.
fn ask_until(
    ui: &mut Ui,
    editor: &Entity<CodeEditor>,
    what: &str,
    done: impl Fn(&[(String, bool)]) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut asked = Instant::now();
    loop {
        ui.cx.run_until_parked();
        ui.frame(|_, _| ());
        if done(&rows(ui, editor)) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        if asked.elapsed() > Duration::from_secs(3) {
            ui.frame(|_, cx| editor.update(cx, |e, cx| e.show_completions(cx)));
            asked = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
