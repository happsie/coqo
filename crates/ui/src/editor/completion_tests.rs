// SPDX-License-Identifier: Apache-2.0

//! The completion menu and signature help (#504) with a scripted
//! [`LanguageAssist`], in a headless editor. The same paths against the
//! daemon and the mock language server are in `coqo`'s file tab tests.

#![allow(clippy::single_range_in_vec_init)]

use std::cell::RefCell;

use super::tests::{Harness, open};
use super::*;

/// What the scripted server answers, and what it was asked.
#[derive(Default)]
struct Script {
    items: Vec<CompletionItem>,
    resolved: Option<CompletionItem>,
    signature: Option<SignatureInfo>,
    asked: RefCell<Vec<(usize, Option<char>)>>,
    resolves: RefCell<usize>,
}

struct Fake(Rc<Script>);

impl LanguageAssist for Fake {
    fn completions(
        &self,
        offset: usize,
        trigger: Option<char>,
        _: &mut App,
    ) -> gpui_kit::Task<Option<Completions>> {
        self.0.asked.borrow_mut().push((offset, trigger));
        gpui_kit::Task::ready(Some(Completions {
            items: self.0.items.clone(),
            incomplete: false,
        }))
    }

    fn resolve(
        &self,
        item: &CompletionItem,
        _: &mut App,
    ) -> gpui_kit::Task<Option<CompletionItem>> {
        *self.0.resolves.borrow_mut() += 1;
        let out = self
            .0
            .resolved
            .clone()
            .filter(|r| r.label == item.label)
            .unwrap_or_else(|| item.clone());
        gpui_kit::Task::ready(Some(out))
    }

    fn signature_help(&self, _: usize, _: &mut App) -> gpui_kit::Task<Option<SignatureInfo>> {
        gpui_kit::Task::ready(self.0.signature.clone())
    }
}

fn item(label: &str, kind: CompletionKind) -> CompletionItem {
    CompletionItem {
        label: label.into(),
        kind: Some(kind),
        insert: label.into(),
        ..CompletionItem::default()
    }
}

const TEXT: &str = "fn total_price() {}\nfn main() {\n    let total_count = 1;\n    to";

fn harness(script: Script) -> (Harness, Rc<Script>) {
    let script = Rc::new(script);
    let mut h = open(TEXT);
    let assist = Fake(script.clone());
    h.with(|editor, _, cx| {
        editor.set_language(Some("rust"), cx);
        editor.set_word_completion(true, cx);
        editor.set_assist(Some(Rc::new(assist)), cx);
        editor.set_selections(&[TEXT.len()..TEXT.len()], cx);
    });
    (h, script)
}

fn rows(h: &mut Harness) -> Vec<(String, bool)> {
    h.cx.read(|cx| h.editor.read(cx).completion_rows())
}

#[test]
fn server_items_come_first_and_words_below_labelled() {
    let script = Script {
        items: vec![
            item("total_price", CompletionKind::Function),
            item("to_string", CompletionKind::Method),
        ],
        ..Script::default()
    };
    let (mut h, script) = harness(script);
    h.type_text("t");
    let got = rows(&mut h);
    // `tot`: the prefix match before the subsequence one, and
    // `total_price` is not repeated as a word.
    assert_eq!(
        got,
        [
            ("total_price".to_owned(), false),
            ("to_string".to_owned(), false),
            ("total_count".to_owned(), true),
        ]
    );
    assert_eq!(script.asked.borrow().len(), 1);
    // Typing on in the same word filters what the editor has: no new
    // request, and the server's rows stay first.
    h.type_text("a");
    assert_eq!(
        rows(&mut h),
        [
            ("total_price".to_owned(), false),
            ("total_count".to_owned(), true),
        ]
    );
    assert_eq!(
        script.asked.borrow().len(),
        1,
        "a complete list is filtered"
    );
    // Escape closes it.
    h.press("escape");
    assert!(rows(&mut h).is_empty());
}

#[test]
fn accepting_applies_the_resolved_auto_import_in_one_undo_step() {
    let mut resolved = item("HashMap", CompletionKind::Struct);
    resolved.documentation = Some(Documentation {
        text: "A hash map.".into(),
        markdown: true,
    });
    resolved.additional_edits = vec![(0..0, "use std::collections::HashMap;\n".into())];
    let mut unresolved = item("HashMap", CompletionKind::Struct);
    unresolved.handle = Some("c1.0".into());
    let script = Script {
        items: vec![unresolved],
        resolved: Some(resolved),
        ..Script::default()
    };
    let (mut h, script) = harness(script);
    h.type_text(" ");
    h.type_text("Ha");
    let doc = h.cx.read(|cx| {
        h.editor
            .read(cx)
            .selected_completion()
            .and_then(|i| i.documentation.clone())
    });
    assert_eq!(
        doc.map(|d| d.text).as_deref(),
        Some("A hash map."),
        "resolved when selected"
    );
    assert_eq!(*script.resolves.borrow(), 1);
    h.press("enter");
    let text = h.text();
    assert!(
        text.starts_with("use std::collections::HashMap;\nfn total_price"),
        "{text}"
    );
    assert!(text.ends_with("    to HashMap"), "{text}");
    assert!(rows(&mut h).is_empty());
    // The cursor is after the inserted name.
    let end = text.len();
    assert_eq!(h.cx.read(|cx| h.editor.read(cx).selections(cx)), [end..end]);
    // One undo takes back the name and the import together.
    h.press(if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    });
    let text = h.text();
    assert!(text.starts_with("fn total_price"), "{text}");
    assert!(text.ends_with("    to Ha"), "{text}");
}

#[test]
fn a_snippet_is_walked_with_tab() {
    let mut beta = item("total_fn", CompletionKind::Function);
    beta.insert = "total_fn(${1:a}, ${2:b})$0".into();
    beta.snippet = true;
    let script = Script {
        items: vec![beta],
        ..Script::default()
    };
    let (mut h, _) = harness(script);
    h.type_text("t");
    h.press("tab");
    let text = h.text();
    assert!(text.ends_with("    total_fn(a, b)"), "{text}");
    let a = text.rfind("a, b").unwrap();
    assert_eq!(h.cx.read(|cx| h.editor.read(cx).selections(cx)), [a..a + 1]);
    // Typing replaces the placeholder; Tab goes to the next.
    h.type_text("xy");
    h.press("tab");
    let text = h.text();
    assert!(text.ends_with("total_fn(xy, b)"), "{text}");
    let b = text.rfind('b').unwrap();
    assert_eq!(h.cx.read(|cx| h.editor.read(cx).selections(cx)), [b..b + 1]);
    h.press("tab");
    let end = text.len();
    assert_eq!(h.cx.read(|cx| h.editor.read(cx).selections(cx)), [end..end]);
    assert!(h.cx.read(|cx| h.editor.read(cx).snippet_stops().is_none()));
}

#[test]
fn a_trigger_character_asks_the_server_with_it() {
    let script = Script {
        items: vec![item("len", CompletionKind::Method)],
        ..Script::default()
    };
    let (mut h, script) = harness(script);
    h.type_text(".");
    assert_eq!(rows(&mut h), [("len".to_owned(), false)]);
    let end = TEXT.len() + 1;
    assert_eq!(script.asked.borrow().last(), Some(&(end, Some('.'))));
    // Down and Enter pick it.
    h.press("down");
    h.press("enter");
    assert!(h.text().ends_with("to.len"), "{}", h.text());
}

#[test]
fn signature_help_opens_on_a_paren_and_shows_the_active_parameter() {
    let label = "fn add(a: i32, b: i32)";
    let script = Script {
        signature: Some(SignatureInfo {
            label: label.into(),
            active: Some(15..21),
            index: 0,
            count: 1,
            ..SignatureInfo::default()
        }),
        ..Script::default()
    };
    let (mut h, _) = harness(script);
    h.type_text("(");
    let help = h.cx.read(|cx| h.editor.read(cx).signature_help().cloned());
    let help = help.expect("signature help");
    assert_eq!(&help.label[help.active.clone().unwrap()], "b: i32");
    h.press("escape");
    assert!(h.cx.read(|cx| h.editor.read(cx).signature_help().is_none()));
}

#[test]
fn without_a_server_only_words_show_and_nothing_is_asked() {
    let mut h = open(TEXT);
    h.with(|editor, _, cx| {
        editor.set_language(Some("rust"), cx);
        editor.set_word_completion(true, cx);
        editor.set_selections(&[TEXT.len()..TEXT.len()], cx);
    });
    h.type_text("t");
    assert_eq!(
        rows(&mut h),
        [
            ("total_price".to_owned(), true),
            ("total_count".to_owned(), true)
        ]
    );
}

/// Renders the completion menu and signature help offscreen to PNGs for
/// docs/design/completion.md. Needs a GPU:
/// `cargo test -p coqo-ui --features test-support -- --ignored completion_screenshots`.
/// Writes to `$COQO_SHOT_DIR` (default: the system temp dir).
#[cfg(feature = "test-support")]
#[test]
#[ignore = "needs a GPU; run manually"]
fn completion_screenshots() {
    use crate::{Appearance, test::render_offscreen};
    use gpui_kit::{
        AppContext as _, IntoElement, ParentElement as _, Render, Styled as _, div, size,
    };

    struct Shot(Entity<CodeEditor>);
    impl Render for Shot {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .bg(cx.tokens().palette.panel.hsla())
                .pt(px(12.))
                .child(self.0.clone())
        }
    }

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let text = "import { Cart } from \"./cart\";\n\n/**\n * Places the order for everything in the cart.\n */\nexport function placeOrder(cart: Cart, itemsTotal: number) {\n    const total = cart.\n}\n";
    let detail = |label: &str, kind, detail: &str| CompletionItem {
        detail: Some(detail.into()),
        ..item(label, kind)
    };
    let mut add = detail(
        "addItem",
        CompletionKind::Method,
        "(sku: string, quantity: number): void",
    );
    add.documentation = Some(Documentation {
        text: "Adds `quantity` of `sku` to the cart.\n\nThrows when the cart is closed.".into(),
        markdown: true,
    });
    let items = vec![
        add,
        detail("items", CompletionKind::Field, "LineItem[]"),
        CompletionItem {
            documentation: Some(Documentation {
                text: "How many line items the cart holds, counting each `sku` once.".into(),
                markdown: true,
            }),
            ..detail("itemCount", CompletionKind::Method, "(): number")
        },
        detail("id", CompletionKind::Field, "string"),
        detail("isEmpty", CompletionKind::Method, "(): boolean"),
        detail("Cart", CompletionKind::Class, "class Cart"),
    ];
    for shot in ["completion", "signature"] {
        for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
            let items = items.clone();
            let image = render_offscreen(appearance, size(900., 420.), |window, cx| {
                let editor = cx.new(|cx| {
                    let mut editor = CodeEditor::new(text, window, cx);
                    editor.set_language(Some("typescript"), cx);
                    editor.set_word_completion(true, cx);
                    editor.set_assist(
                        Some(Rc::new(Fake(Rc::new(Script {
                            items,
                            signature: Some(SignatureInfo {
                                label: "addItem(sku: string, quantity: number): void".into(),
                                active: Some(21..37),
                                documentation: Some(Documentation {
                                    text: "Adds `quantity` of `sku` to the cart.".into(),
                                    markdown: true,
                                }),
                                parameter_doc: Some(Documentation {
                                    text: "How many to add; at least 1.".into(),
                                    markdown: false,
                                }),
                                index: 0,
                                count: 2,
                            }),
                            ..Script::default()
                        })))),
                        cx,
                    );
                    let at = text.find("= cart.\n").unwrap() + 7;
                    editor.set_selections(&[at..at], cx);
                    editor
                });
                editor.update(cx, |e, cx| e.focus(window, cx));
                let typing = editor.clone();
                let typed = if shot == "completion" {
                    "it"
                } else {
                    "addItem(\"sku-1\", "
                };
                window
                    .spawn(cx, async move |cx| {
                        for ch in typed.chars() {
                            cx.update(|window, cx| {
                                typing.update(cx, |e, cx| e.type_text(&ch.to_string(), window, cx))
                            })
                            .ok();
                        }
                    })
                    .detach();
                cx.new(|_| Shot(editor))
            })
            .expect("offscreen render");
            let path = dir.join(format!("{shot}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}
