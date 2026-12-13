// SPDX-License-Identifier: Apache-2.0

//! The palette's default mode: one mixed search in sections (files,
//! commands, settings, agents, text), the mode chips, and the "More" and
//! "Search in files" rows. Against a real `coqod`, like the finder.

use coqo_protocol::methods::agents::{AgentState, SessionId, SessionInfo};

use super::finder_tests::{Ui, open_ui};
use crate::{
    activity::AgentActivity,
    commands::{
        Command, OPEN_SEARCH_KEY,
        palette::{Chip, Pin},
        register,
    },
    test_support::{Fixture, write},
};
use coqo_ui::test::TestWindowExt as _;

#[allow(unused_imports)]
use coqo_ui::gpui;

coqo_ui::gpui::actions!(palette_sections_test, [KeyboardProbe]);

impl Ui {
    fn headers(&mut self) -> Vec<String> {
        self.cx.read(|cx| {
            self.shell
                .read(cx)
                .palette()
                .map(|p| p.read(cx).headers())
                .unwrap_or_default()
        })
    }

    fn chip(&mut self) -> Chip {
        self.cx.read(|cx| {
            self.shell
                .read(cx)
                .palette()
                .unwrap()
                .read(cx)
                .active_chip(cx)
        })
    }

    fn open_palette(&mut self) {
        self.press(OPEN_SEARCH_KEY);
        assert!(self.palette_open());
    }

    /// Pick the row titled `title` and run it.
    fn pick(&mut self, title: &str) {
        let shell = self.shell.clone();
        let title = title.to_owned();
        self.frame(|window, cx| {
            let palette = shell.read(cx).palette().unwrap().clone();
            palette.update(cx, |p, cx| {
                let ix = p
                    .items()
                    .iter()
                    .position(|i| i.title == title.as_str())
                    .unwrap_or_else(|| panic!("no row {title}"));
                p.select(ix, cx);
                p.confirm(window, cx);
            });
        });
        self.settle();
    }
}

fn session(id: &str, title: &str, state: AgentState) -> SessionInfo {
    SessionInfo {
        id: SessionId(id.into()),
        provider: "fake".into(),
        workspace: None,
        cwd: "/tmp".into(),
        title: Some(title.into()),
        state,
        state_reason: None,
        state_since: Some(1),
        status: None,
        tool_use: Vec::new(),
        worktrees: Vec::new(),
        editor_tools: None,
        editor_tools_reason: None,
        terminal: None,
        skeleton_mode: None,
        walkthrough_mode: None,
        mode: None,
        closed: false,
        created_at: 0,
        updated_at: 1,
        parent: None,
    }
}

#[test]
fn a_plain_query_shows_files_commands_settings_and_text_together() {
    let fixture = Fixture::new();
    write(&fixture.project, "docs/keyboard-notes.md", "notes\n");
    let mut ui = open_ui(&fixture);
    ui.cx.update(|cx| {
        cx.on_action(|_: &KeyboardProbe, _| {});
        register(
            cx,
            [Command::new(
                "test.keyboard",
                "Keyboard test",
                "Test",
                KeyboardProbe,
            )],
        )
    });
    ui.open_palette();
    ui.type_text("keyboard");
    ui.wait_for("the sections", |ui| {
        let titles = ui.titles();
        titles.contains(&"keyboard-notes.md".to_owned())
            && titles.contains(&"Keyboard test".to_owned())
            && titles.contains(&"Keyboard shortcuts".to_owned())
    });
    let headers = ui.headers();
    for want in ["Files", "Commands", "Settings", "Text in files"] {
        assert!(headers.contains(&want.to_owned()), "{headers:?}");
    }
    // The text row stays last.
    assert_eq!(headers.last().map(String::as_str), Some("Text in files"));
    assert_eq!(ui.chip(), Chip::All);

    // The empty field shows the mixed list too.
    ui.type_text("");
    assert!(ui.headers().len() >= 2);
}

#[test]
fn the_best_matching_section_goes_first() {
    let fixture = Fixture::new();
    write(&fixture.project, "src/zkzezyzbzozazrzd.rs", "x\n");
    let mut ui = open_ui(&fixture);
    ui.cx.update(|cx| {
        cx.on_action(|_: &KeyboardProbe, _| {});
        register(
            cx,
            [Command::new(
                "test.keyboard",
                "Keyboard",
                "Test",
                KeyboardProbe,
            )],
        )
    });
    ui.open_palette();
    ui.type_text("keyboard");
    ui.wait_for("files", |ui| ui.headers().contains(&"Files".to_owned()));
    let headers = ui.headers();
    let at = |name: &str| headers.iter().position(|h| h == name);
    // Settings (the "Keyboard shortcuts" page) and Commands match the word
    // in full; both come before the text row.
    assert!(at("Commands") < at("Files"), "{headers:?}");
    assert_eq!(headers.last().map(String::as_str), Some("Text in files"));
}

#[test]
fn chips_switch_modes_and_a_prefix_lights_its_chip() {
    let fixture = Fixture::new();
    let mut ui = open_ui(&fixture);
    ui.open_palette();
    assert_eq!(ui.chip(), Chip::All);

    ui.frame(|window, cx| window.click("palette-chip-commands", cx));
    ui.settle();
    let text = ui
        .cx
        .read(|cx| ui.shell.read(cx).palette().unwrap().read(cx).text(cx));
    assert_eq!(text, ">");
    assert_eq!(ui.chip(), Chip::Prefix(">"));
    assert!(ui.headers().is_empty(), "one mode shows no sections");

    ui.frame(|window, cx| window.click("palette-chip-files", cx));
    ui.settle();
    assert_eq!(ui.chip(), Chip::Files);

    ui.frame(|window, cx| window.click("palette-chip-all", cx));
    ui.settle();
    assert_eq!(ui.chip(), Chip::All);

    // Typing a prefix lights its chip.
    ui.type_text(">");
    assert_eq!(ui.chip(), Chip::Prefix(">"));
    ui.type_text("");
}

#[test]
fn the_text_row_opens_the_search_pane_with_the_query() {
    let fixture = Fixture::new();
    write(&fixture.project, "src/lib.rs", "fn needle() {}\n");
    let mut ui = open_ui(&fixture);
    ui.open_palette();
    ui.type_text("needle");
    ui.wait_for("the text row", |ui| {
        ui.titles()
            .contains(&"Search for \"needle\" in files".to_owned())
    });
    ui.pick("Search for \"needle\" in files");
    assert!(!ui.palette_open());
    let query = ui.cx.read(|cx| {
        let view = ui.shell.read(cx).sidebar_pane(crate::search::PANE)?;
        let pane = view.downcast::<crate::search::pane::SearchPane>().ok()?;
        Some(pane.read(cx).query_input().read(cx).text(cx))
    });
    assert_eq!(query.as_deref(), Some("needle"));
}

#[test]
fn a_more_row_switches_to_its_mode() {
    let fixture = Fixture::new();
    for i in 0..9 {
        write(&fixture.project, &format!("src/morefile{i}.rs"), "x\n");
    }
    let mut ui = open_ui(&fixture);
    ui.open_palette();
    ui.type_text("morefile");
    ui.wait_for("the more row", |ui| {
        ui.titles().contains(&"More files".to_owned())
    });
    let shown = ui.items().iter().filter(|i| i.glyph.is_some()).count();
    assert_eq!(shown, 6);
    ui.pick("More files");
    assert!(ui.palette_open());
    assert_eq!(ui.chip(), Chip::Files);
    ui.wait_for("all the files", |ui| {
        ui.items().iter().filter(|i| i.glyph.is_some()).count() == 9
    });
    assert!(ui.headers().is_empty());
}

#[test]
fn agents_are_found_by_title_with_their_status() {
    let fixture = Fixture::new();
    let mut ui = open_ui(&fixture);
    ui.cx.update(|cx| {
        let activity = AgentActivity::global(cx).expect("activity");
        activity.update(cx, |a, cx| {
            a.set_for_tests(
                vec![
                    session("s1", "Fix flaky checkout test", AgentState::Working),
                    session("s2", "Unrelated chat", AgentState::Idle),
                ],
                cx,
            )
        });
    });
    ui.open_palette();
    ui.type_text("flaky");
    ui.wait_for("the agent", |ui| {
        ui.items()
            .iter()
            .any(|i| i.title == "Fix flaky checkout test")
    });
    assert!(ui.headers().contains(&"Agents".to_owned()));
    let item = ui
        .items()
        .into_iter()
        .find(|i| i.title == "Fix flaky checkout test")
        .unwrap();
    assert_eq!(item.status, Some(AgentState::Working));
    assert!(!ui.titles().contains(&"Unrelated chat".to_owned()));
}

#[test]
fn go_to_file_stays_on_files() {
    let fixture = Fixture::new();
    let mut ui = open_ui(&fixture);
    ui.press(super::finder::FIND_FILE_KEY);
    assert!(ui.palette_open());
    assert_eq!(ui.chip(), Chip::Files);
    let pin = ui
        .cx
        .read(|cx| ui.shell.read(cx).palette().unwrap().read(cx).pin());
    assert_eq!(pin, Pin::Files);
    assert!(ui.headers().is_empty());
}

/// No top bar (#1163): the search is a button at the end of the tab strip;
/// the palette it opens is centred on the window, under the strip.
#[test]
fn the_palette_is_centred_on_the_window_under_the_tab_strip() {
    use coqo_ui::gpui::{px, size};
    let fixture = Fixture::new();
    let mut ui = open_ui(&fixture);
    for width in [1440., 1000.] {
        ui.frame(|window, _| window.resize(size(px(width), px(900.))));
        ui.settle();
        let (search, window_width) = ui.frame(|window, _| {
            (
                window.find("commands-button").bounds(),
                f32::from(window.viewport_size().width),
            )
        });
        assert!(f32::from(search.left()) > window_width / 2., "{search:?}");
        ui.open_palette();
        let card = ui.frame(|window, _| window.find("command-palette").bounds());
        let centre = f32::from(card.origin.x + card.size.width / 2.);
        assert!(
            (centre - window_width / 2.).abs() <= 1.,
            "palette centre {centre}, window centre {}",
            window_width / 2.
        );
        assert!(card.top() >= search.bottom(), "{card:?} over {search:?}");
        ui.press("escape");
    }
}

/// `Ctrl/Cmd+E` opens the palette on the files and chats the workspace
/// opened lately, most recent first, with the file's glyph or the chat's
/// icon; typing filters, Enter opens the file or the chat.
#[test]
fn ctrl_e_lists_recent_files_and_chats_and_opens_them() {
    use super::finder::RecentFiles;
    use super::recent::{OPEN_RECENT_KEY, PREFIX};
    use crate::workspace::Workspaces;

    let fixture = Fixture::new();
    write(&fixture.project, "src/alpha.rs", "a\n");
    write(&fixture.project, "src/beta.rs", "b\n");
    let mut ui = open_ui(&fixture);
    let (workspace, root) = ui.cx.read(|cx| {
        let info = Workspaces::global(cx).unwrap().read(cx).current().cloned();
        let info = info.unwrap();
        (info.id.clone(), info.roots[0].id)
    });
    ui.cx.update(|cx| {
        let activity = AgentActivity::global(cx).expect("activity");
        activity.update(cx, |a, cx| {
            let mut info = session("s1", "Fix flaky checkout test", AgentState::Done);
            info.workspace = Some(workspace.0.clone());
            a.set_for_tests(vec![info], cx)
        });
        // Oldest first: alpha.rs, the chat, beta.rs.
        RecentFiles::touch(&workspace, root, "src/alpha.rs", cx);
        RecentFiles::touch_chat(&workspace, "s1", cx);
        RecentFiles::touch(&workspace, root, "src/beta.rs", cx);
    });

    ui.press(OPEN_RECENT_KEY);
    assert!(ui.palette_open());
    assert_eq!(
        ui.cx
            .read(|cx| ui.shell.read(cx).palette().unwrap().read(cx).text(cx)),
        PREFIX
    );
    assert_eq!(
        ui.titles(),
        ["beta.rs", "Fix flaky checkout test", "alpha.rs"]
    );
    let items = ui.items();
    assert_eq!(items[0].glyph.as_deref(), Some("beta.rs"), "a file's glyph");
    assert!(items[1].icon.is_some(), "a chat's icon");
    // Not a section of the mixed list: its prefix alone reaches it.
    ui.type_text("");
    assert!(!ui.headers().contains(&"Recent".to_owned()));

    // Typing filters.
    ui.type_text("alp");
    assert_eq!(ui.titles(), ["alpha.rs"]);
    ui.press("backspace backspace backspace");
    ui.type_text("flaky");
    assert_eq!(ui.titles(), ["Fix flaky checkout test"]);

    // Enter opens the chat's tab ...
    ui.press("enter");
    ui.settle();
    assert!(!ui.palette_open());
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    assert!(
        ui.cx.read(|cx| dock
            .read(cx)
            .find_tab(crate::chat::KIND, "s1", cx)
            .is_some()),
        "the chat opened"
    );
    // ... and the file's, in the editor.
    ui.press(OPEN_RECENT_KEY);
    ui.type_text("alp");
    ui.press("enter");
    ui.wait_for("the file", |ui| {
        ui.active_path().as_deref() == Some("src/alpha.rs")
    });
    // Opening a chat or a file moves it to the top.
    ui.press(OPEN_RECENT_KEY);
    assert_eq!(ui.titles()[0], "alpha.rs");
}
