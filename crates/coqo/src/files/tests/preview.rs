// SPDX-License-Identifier: Apache-2.0

//! The markdown preview of a file tab (#596), in the real shell.

use coqo_ui::{dock::TabItem as _, gpui::Entity, test::TestWindowExt as _};

use super::{FileEditor, Ui, open_main, open_ui};
use crate::{files::preview::PreviewMode, test_support::Fixture};

fn open_readme(fixture: &Fixture) -> (Ui, Entity<FileEditor>) {
    let mut ui = open_ui(fixture, Some(fixture.project.clone()));
    ui.wait_for_tree();
    let tab = ui.open_file("README.md");
    (ui, tab)
}

fn mode(ui: &mut Ui, tab: &Entity<FileEditor>) -> PreviewMode {
    ui.cx.read(|cx| tab.read(cx).preview_mode())
}

#[test]
fn the_toggle_switches_a_markdown_tab_between_source_preview_and_both() {
    let fixture = Fixture::new();
    let (mut ui, tab) = open_readme(&fixture);
    assert_eq!(mode(&mut ui, &tab), PreviewMode::Source);
    ui.frame(|window, _| assert!(window.try_find("file-preview").is_none()));

    ui.frame(|window, cx| window.click("preview-rendered", cx));
    assert_eq!(mode(&mut ui, &tab), PreviewMode::Preview);
    ui.frame(|window, _| assert!(window.find("file-preview").visible()));

    ui.frame(|window, cx| window.click("preview-split", cx));
    assert_eq!(mode(&mut ui, &tab), PreviewMode::Split);
    ui.frame(|window, _| assert!(window.find("file-preview").visible()));

    ui.frame(|window, cx| window.click("preview-source", cx));
    assert_eq!(mode(&mut ui, &tab), PreviewMode::Source);
    ui.frame(|window, _| assert!(window.try_find("file-preview").is_none()));
}

#[test]
fn only_markdown_tabs_have_the_toggle() {
    let fixture = Fixture::new();
    let (mut ui, _) = open_main(&fixture);
    ui.frame(|window, _| assert!(window.try_find("preview-toggle").is_none()));
}

#[test]
fn the_mode_is_saved_with_the_tab() {
    let fixture = Fixture::new();
    let (mut ui, tab) = open_readme(&fixture);
    ui.frame(|window, cx| window.click("preview-split", cx));
    let saved = ui.cx.read(|cx| tab.read(cx).save(cx));
    assert_eq!(saved["preview"], "split");
    let restored = ui.frame(|window, cx| crate::files::editor::restore(&saved, window, cx));
    let restored = restored.unwrap().downcast::<FileEditor>().unwrap();
    assert_eq!(mode(&mut ui, &restored), PreviewMode::Split);
}

#[test]
fn the_side_by_side_preview_follows_typing() {
    let fixture = Fixture::new();
    let (mut ui, tab) = open_readme(&fixture);
    ui.frame(|window, cx| window.click("preview-split", cx));
    let notified = std::rc::Rc::new(std::cell::Cell::new(0));
    let _watch = ui.cx.update(|cx| {
        let notified = notified.clone();
        cx.observe(&tab, move |_, _| notified.set(notified.get() + 1))
    });
    ui.type_at(&tab, 0, "Hello ");
    // The preview shows the buffer, which the file on disk doesn't have yet.
    let shown = ui.cx.read(|cx| tab.read(cx).preview_text(cx));
    assert_eq!(shown.as_deref(), Some("Hello # Demo\n"));
    assert!(notified.get() > 0, "the tab re-renders with the edit");
    assert_eq!(
        std::fs::read_to_string(fixture.project.join("README.md")).unwrap(),
        "# Demo\n"
    );
}

#[test]
fn a_relative_link_opens_the_file_and_reuses_its_tab() {
    let fixture = Fixture::new();
    let (mut ui, _) = open_readme(&fixture);
    let (workspace, root) = ui.workspace_id();
    ui.frame(|window, cx| {
        crate::files::editor::open_preview_link(
            &workspace,
            root,
            "README.md",
            "src/main.rs",
            window,
            cx,
        )
    });
    let has_main = |ui: &mut Ui| {
        ui.file_tabs()
            .iter()
            .any(|t| ui.cx.read(|cx| t.read(cx).path() == "src/main.rs"))
    };
    ui.wait_for("the linked file's tab", has_main);
    let count = ui.file_tabs().len();
    ui.frame(|window, cx| {
        crate::files::editor::open_preview_link(
            &workspace,
            root,
            "README.md",
            "./src/main.rs#x",
            window,
            cx,
        )
    });
    assert_eq!(ui.file_tabs().len(), count);
}
