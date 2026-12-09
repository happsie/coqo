// SPDX-License-Identifier: Apache-2.0

//! The Settings tab against a real daemon with a temporary config
//! directory: opening it, switching the theme live, toggling auto-reveal,
//! and edits by hand showing up.

use std::{
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_ui::{
    ActiveTokens as _, Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::page::{self, OpenSettings, SettingsPage};
use super::{AUTO_REVEAL, THEME, fonts};
use crate::daemon::{self, DaemonConfig};
use crate::shell::{DEFAULT_WORKSPACE, Shell};
use crate::test_support::{Fixture, TIMEOUT};
use crate::workspace::{self, Workspaces};

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    config: PathBuf,
    _fixture: Fixture,
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

fn open_ui(user_settings: &str) -> Ui {
    open_ui_with_themes(user_settings, &[])
}

/// The UI with these `(file name, text)` theme files in its themes folder.
fn open_ui_with_themes(user_settings: &str, themes: &[(&str, &str)]) -> Ui {
    let fixture = Fixture::new();
    let config = fixture.daemon.config_dir();
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join(super::FILE_NAME), user_settings).unwrap();
    let themes_dir = config.join(crate::themes::DIR_NAME);
    std::fs::create_dir_all(&themes_dir).unwrap();
    for (name, text) in themes {
        std::fs::write(themes_dir.join(name), text).unwrap();
    }
    let mut cx = TestAppContext::single();
    cx.executor().allow_parking();
    let paths = fixture.daemon.paths.clone();
    let folder = fixture.project.clone();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(paths);
        config.spawn = false;
        daemon::init(config, cx);
        workspace::init(Some(folder), cx);
        crate::shell::init(cx);
        crate::themes::init_at(themes_dir, cx);
        super::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1440.), px(900.)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            let store = Rc::new(MemoryLayoutStore::default());
            cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx))
        })
        .expect("open shell window")
    });
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    let mut ui = Ui {
        cx,
        window,
        shell,
        config: config.join(super::FILE_NAME),
        _fixture: fixture,
    };
    ui.wait_for("the workspace", |ui| {
        ui.cx
            .read(|cx| Workspaces::global(cx).and_then(|w| w.read(cx).current().cloned()))
            .is_some()
    });
    ui.wait_for("the settings", |ui| {
        ui.cx.read(|cx| super::get(cx).snapshot().is_some())
    });
    ui
}

impl Ui {
    fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    fn wait_for(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.cx.run_until_parked();
            self.frame(|_, _| ());
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn visible(&mut self, id: &str) -> bool {
        let id = name(id);
        self.frame(|window, _| window.try_find(id).is_some_and(|e| e.visible()))
    }

    fn click(&mut self, id: &str) {
        // The section list scrolls in a short window: bring the entry in,
        // from either end of the list, then in steps.
        if id.starts_with("settings-nav-") && id != "settings-nav-list" {
            let scroll = |ui: &mut Self, delta: f32| {
                ui.frame(|window, cx| {
                    window.scroll(
                        name("settings-nav-list"),
                        coqo_ui::gpui::ScrollDelta::Pixels(Point::new(px(0.), px(delta))),
                        cx,
                    )
                });
                ui.cx.run_until_parked();
            };
            // In the list whole, so its centre (where the click lands) is
            // not clipped by the list's edge.
            let inside = |ui: &mut Self| {
                let (entry, list) = (name(id), name("settings-nav-list"));
                ui.frame(|window, _| {
                    let Some(entry) = window.try_find(entry).filter(|e| e.visible()) else {
                        return false;
                    };
                    let (entry, list) = (entry.bounds(), window.find(list).bounds());
                    entry.top() >= list.top() && entry.bottom() <= list.bottom()
                })
            };
            scroll(self, 100_000.);
            if !inside(self) {
                scroll(self, -100_000.);
                for _ in 0..30 {
                    if inside(self) {
                        break;
                    }
                    scroll(self, -120.);
                }
            }
        }
        // A setting is on the page; the list's click scrolls it into view
        // a frame later.
        if id.starts_with("setting-") {
            self.wait_for("the control to be in view", |ui| ui.visible(id));
        }
        let id = name(id);
        self.frame(|window, cx| window.click(id, cx));
    }

    fn shows(&mut self, id: &str) -> bool {
        let id = name(id);
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn page(&mut self) -> Option<Entity<SettingsPage>> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            let id = dock.find_tab(page::KIND, page::KIND, cx)?;
            dock.tab(id)?.downcast::<SettingsPage>()
        })
    }

    fn theme(&mut self) -> Appearance {
        self.cx.read(|cx| cx.tokens().choice)
    }

    fn file(&self) -> String {
        std::fs::read_to_string(&self.config).unwrap_or_default()
    }
}

#[test]
fn the_page_switches_the_theme_live_and_saves_settings() {
    let mut ui = open_ui("# My settings\n[appearance]\ntheme = \"dark\"\n");
    ui.wait_for("the dark theme", |ui| ui.theme() == Appearance::Dark);

    // The palette command (and its key) opens the tab; again, it comes
    // forward instead of a second one.
    assert!(ui.cx.update(|cx| {
        crate::commands::registry::registry(cx)
            .get("settings.open")
            .is_some()
    }));
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.page().is_some());
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    let tabs = ui.cx.read(|cx| {
        let dock = ui.shell.read(cx).dock().clone();
        let dock = dock.read(cx);
        dock.tree()
            .tabs()
            .into_iter()
            .filter(|t| t.kind == page::KIND)
            .count()
    });
    assert_eq!(tabs, 1);

    // The sections nav: the schema's sections and the keyboard page.
    ui.wait_for("the nav", |ui| ui.shows("settings-nav-appearance"));
    assert!(ui.shows("settings-nav-files"));
    assert!(ui.shows("settings-nav-claude"));
    assert!(ui.shows("settings-nav-keyboard"));

    // Appearance is first: its theme row opens the Themes page, where
    // Light applies at once and is saved.
    ui.click("setting-appearance.theme");
    ui.wait_for("the themes page", |ui| ui.shows("theme-row-light"));
    ui.click("theme-row-light");
    ui.wait_for("the light theme", |ui| ui.theme() == Appearance::Light);
    ui.wait_for("the file to say light", |ui| {
        ui.file().contains("theme = \"light\"")
    });
    assert!(ui.file().starts_with("# My settings\n"), "{}", ui.file());

    // Files: auto-reveal, saved.
    ui.click("settings-nav-files");
    ui.wait_for("the files section", |ui| {
        ui.shows("setting-files.auto_reveal")
    });
    ui.click("setting-files.auto_reveal");
    assert!(ui.cx.read(|cx| super::get(cx).bool(AUTO_REVEAL, None)));
    ui.wait_for("auto_reveal in the file", |ui| {
        ui.file().contains("[files]\nauto_reveal = true")
    });
    // The palette toggle flips the same saved setting.
    ui.frame(|window, cx| window.dispatch_action(Box::new(crate::files::ToggleAutoReveal), cx));
    ui.wait_for("auto_reveal off in the file", |ui| {
        ui.file().contains("auto_reveal = false")
    });

    // An edit by hand applies live.
    let text = ui.file().replace("theme = \"light\"", "theme = \"dark\"");
    std::fs::write(&ui.config, text).unwrap();
    ui.wait_for("the dark theme again", |ui| ui.theme() == Appearance::Dark);

    // A broken file is reported on the page; the last good values stay.
    std::fs::write(&ui.config, "[appearance]\ntheme = \"light\n").unwrap();
    ui.click("settings-nav-appearance");
    ui.wait_for("the problem banner", |ui| ui.shows("settings-problems"));
    assert_eq!(ui.theme(), Appearance::Dark);
    assert_eq!(
        ui.cx.read(|cx| super::get(cx).value(THEME, None)),
        Some("dark".into())
    );

    // The keyboard shortcuts page is a placeholder for its editor.
    ui.click("settings-nav-keyboard");
    ui.wait_for("the keyboard page", |ui| ui.shows("settings-keyboard"));
}

#[test]
fn copy_on_select_is_on_by_default_and_follows_the_setting() {
    let ui = open_ui("");
    assert!(
        ui.cx
            .read(|cx| super::get(cx).bool(super::COPY_ON_SELECT, None))
    );
    assert!(ui.cx.read(coqo_ui::copy_on_select::enabled));
    ui.cx
        .update(|cx| super::set(cx, super::COPY_ON_SELECT, Some(false.into()), None));
    assert!(!ui.cx.read(coqo_ui::copy_on_select::enabled));
    ui.cx
        .update(|cx| super::set(cx, super::COPY_ON_SELECT, Some(true.into()), None));
    assert!(ui.cx.read(coqo_ui::copy_on_select::enabled));
}

#[test]
fn copy_on_select_off_in_the_file_turns_the_switch_off() {
    let ui = open_ui("[editor]\ncopy_on_select = false\n");
    assert!(!ui.cx.read(coqo_ui::copy_on_select::enabled));
}

#[test]
fn workspace_scope_writes_the_workspaces_file() {
    let mut ui = open_ui("[appearance]\ntheme = \"dark\"\n");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-nav-files"));
    ui.click("settings-nav-files");
    ui.click("settings-scope-workspace");
    ui.wait_for("the workspace scope", |ui| {
        let page = ui.page().unwrap();
        ui.cx.read(|cx| page.read(cx).scope()) == page::Scope::Workspace
    });
    ui.click("setting-files.auto_reveal");
    let project = std::fs::canonicalize(&ui._fixture.project).unwrap();
    let ws_file = project.join(".coqo/settings.toml");
    ui.wait_for("the workspace file", |_| {
        std::fs::read_to_string(&ws_file).is_ok_and(|t| t.contains("auto_reveal = true"))
    });
    let id = ui
        .cx
        .read(|cx| Workspaces::global(cx).and_then(|w| w.read(cx).current().map(|w| w.id.clone())))
        .unwrap();
    ui.wait_for("the override", |ui| {
        ui.cx.read(|cx| super::get(cx).bool(AUTO_REVEAL, Some(&id)))
    });
    assert!(!ui.cx.read(|cx| super::get(cx).bool(AUTO_REVEAL, None)));
    assert!(!ui.file().contains("auto_reveal"));
}

#[test]
fn a_text_field_is_multi_line_and_saves_its_newlines() {
    use coqo_ui::gpui::Focusable as _;
    const KEY: &str = "git.commit_message_prompt";
    let mut ui = open_ui("");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-nav-git"));
    ui.click("settings-nav-git");
    // Folded to an Edit button; it opens the field in place.
    assert!(!ui.shows(&format!("setting-{KEY}")));
    ui.click(&format!("setting-edit-{KEY}"));
    ui.wait_for("the field", |ui| ui.shows(&format!("setting-{KEY}")));
    let input = ui
        .page()
        .and_then(|page| ui.cx.read(|cx| page.read(cx).input_for(KEY)))
        .expect("the field's input");
    // Pre-filled with the default guidance, under the title: full width.
    assert_eq!(
        ui.cx.read(|cx| input.read(cx).text(cx)),
        coqo_protocol::methods::settings::DEFAULT_COMMIT_MESSAGE_PROMPT
    );
    let bounds = ui.frame(|window, _| window.try_find(name(&format!("setting-{KEY}"))).unwrap());
    let section = ui.frame(|window, _| window.find(name("settings-section-git")).bounds());
    assert!(
        bounds.bounds().size.width > px(300.)
            && (bounds.bounds().size.width - section.size.width).abs() <= px(1.),
        "full width, not the 260 px box: {bounds:?} in {section:?}"
    );
    // Typing a newline (Enter inserts one) is saved as part of the value.
    ui.frame(|window, cx| {
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        input.update(cx, |input, cx| input.set_text("", window, cx));
        window.input("Line one", cx);
        window.press("enter", cx);
        window.input("Line two", cx);
    });
    ui.cx.run_until_parked();
    assert_eq!(
        ui.cx.read(|cx| input.read(cx).text(cx)),
        "Line one\nLine two"
    );
    ui.cx.executor().advance_clock(page::SAVE_PAUSE);
    ui.wait_for("the saved value", |ui| {
        ui.cx.read(|cx| {
            super::get(cx)
                .value(KEY, None)
                .is_some_and(|v| v.as_str() == Some("Line one\nLine two"))
        })
    });
}

const GIT_TEXT: &str = "git.commit_message_prompt";

/// Open Settings > Git and type `text` into the commit prompt's field of
/// the user's or the workspace's file, without waiting for the save.
fn type_into_git_text(ui: &mut Ui, workspace: bool, text: &str) {
    use coqo_ui::gpui::Focusable as _;
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-nav-git"));
    ui.click("settings-nav-git");
    if workspace {
        ui.click("settings-scope-workspace");
        ui.wait_for("the workspace scope", |ui| {
            let page = ui.page().unwrap();
            ui.cx.read(|cx| page.read(cx).scope()) == page::Scope::Workspace
        });
    }
    ui.click(&format!("setting-edit-{GIT_TEXT}"));
    ui.wait_for("the field", |ui| ui.shows(&format!("setting-{GIT_TEXT}")));
    let page = ui.page().unwrap();
    let input = ui
        .cx
        .read(|cx| {
            let page = page.read(cx);
            if workspace {
                page.workspace_input_for(GIT_TEXT)
            } else {
                page.input_for(GIT_TEXT)
            }
        })
        .expect("the field's input");
    ui.frame(|window, cx| {
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        input.update(cx, |input, cx| input.set_text("", window, cx));
        window.input(text, cx);
    });
    ui.cx.run_until_parked();
}

#[test]
fn a_pending_save_goes_to_the_file_it_was_typed_for() {
    let mut ui = open_ui("");
    type_into_git_text(&mut ui, true, "for the workspace");
    // Back to the user's file before the pause is over.
    ui.click("settings-scope-user");
    ui.cx.executor().advance_clock(page::SAVE_PAUSE);
    let project = std::fs::canonicalize(&ui._fixture.project).unwrap();
    let ws_file = project.join(".coqo/settings.toml");
    ui.wait_for("the workspace file", |_| {
        std::fs::read_to_string(&ws_file).is_ok_and(|t| t.contains("for the workspace"))
    });
    assert!(!ui.file().contains("for the workspace"), "{}", ui.file());
}

#[test]
fn closing_the_tab_saves_an_edit_still_waiting_for_its_pause() {
    let mut ui = open_ui("");
    type_into_git_text(&mut ui, false, "typed just before closing");
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    let id = ui
        .cx
        .read(|cx| dock.read(cx).find_tab(page::KIND, page::KIND, cx))
        .expect("the settings tab");
    ui.cx
        .update(|cx| dock.update(cx, |dock, cx| dock.close_tab(id, cx)));
    ui.wait_for("the saved value", |ui| {
        ui.file().contains("typed just before closing")
    });
}

#[test]
fn a_field_follows_its_file_when_it_changes_elsewhere() {
    let mut ui = open_ui("[git]\ncommit_message_prompt = \"from the file\"\n");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-nav-git"));
    ui.click("settings-nav-git");
    ui.click(&format!("setting-edit-{GIT_TEXT}"));
    ui.wait_for("the field", |ui| ui.shows(&format!("setting-{GIT_TEXT}")));
    let page = ui.page().unwrap();
    let input = ui
        .cx
        .read(|cx| page.read(cx).input_for(GIT_TEXT))
        .expect("the field's input");
    assert_eq!(ui.cx.read(|cx| input.read(cx).text(cx)), "from the file");
    ui.cx
        .update(|cx| super::set_local(cx, GIT_TEXT, "changed elsewhere"));
    ui.wait_for("the new text", |ui| {
        ui.cx.read(|cx| input.read(cx).text(cx)) == "changed elsewhere"
    });
}

#[test]
fn text_values_parse_by_kind() {
    use coqo_protocol::methods::settings::FieldKind;
    use serde_json::json;
    assert_eq!(page::parse_text(FieldKind::Integer, " 4 "), Ok(json!(4)));
    assert!(page::parse_text(FieldKind::Integer, "4.5").is_err());
    assert_eq!(page::parse_text(FieldKind::Number, "4.5"), Ok(json!(4.5)));
    assert_eq!(
        page::parse_text(FieldKind::StringList, "a, b,,c"),
        Ok(json!(["a", "b", "c"]))
    );
    assert_eq!(
        page::parse_text(FieldKind::Text, " a\nb \n"),
        Ok(json!("a\nb"))
    );
    assert_eq!(page::value_text(&json!(["a", "b"])), "a, b");
    assert_eq!(page::choice_label("on-save"), "On save");
}

/// Offscreen screenshots of the Settings tab, dark and light, into
/// `$COQO_SHOT_DIR` (default: the system temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn settings_screenshots() {
    use coqo_protocol::methods::settings::{
        FieldInfo, FieldKind, FieldScope, FileSettings, GetResult, SectionInfo, SettingsProblem,
    };
    use coqo_ui::test::render_offscreen;
    use serde_json::json;

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let field = |key: &str, title: &str, desc: &str, kind, default, values: &[&str]| FieldInfo {
        key: key.into(),
        title: title.into(),
        description: desc.into(),
        kind,
        default,
        values: values.iter().map(|v| (*v).to_owned()).collect(),
        minimum: None,
        maximum: None,
        scope: FieldScope::Workspace,
    };
    let section = |id: &str, title: &str, desc: &str, order, fields| SectionInfo {
        id: id.into(),
        title: title.into(),
        description: Some(desc.into()),
        notice: None,
        order: Some(order),
        provider: "coqo.workbench".into(),
        fields,
    };
    let snapshot = GetResult {
        sections: vec![
            section(
                "appearance",
                "Appearance",
                "How Coqo looks.",
                10,
                vec![FieldInfo {
                    scope: FieldScope::User,
                    ..field(
                        THEME,
                        "Theme",
                        "System follows your operating system's light or dark mode. More themes, and your own, are on the Themes page.",
                        FieldKind::String,
                        json!("system"),
                        &[],
                    )
                }],
            ),
            section(
                "files",
                "Files",
                "The file tree.",
                20,
                vec![field(
                    AUTO_REVEAL,
                    "Reveal the active file in the tree",
                    "Switching to a file tab expands its folders in the tree and selects it, without moving the focus.",
                    FieldKind::Boolean,
                    json!(false),
                    &[],
                )],
            ),
            SectionInfo {
                notice: Some(
                    "These are read when Coqo's daemon starts, so a change applies once it \
                     restarts."
                        .into(),
                ),
                ..section(
                    "claude",
                    "Claude Code",
                    "Coqo starts your own, unmodified Claude Code and you sign in there \
                 (claude /login).",
                    30,
                    vec![
                        field(
                            "claude.guide",
                            "Append Coqo's operating guide to Claude's system prompt",
                            "Add a short guide on when to use Coqo's editor tools to Claude Code's own system prompt.",
                            FieldKind::Boolean,
                            json!(true),
                            &[],
                        ),
                        field(
                            "claude.model",
                            "Default model",
                            "Used by new chats.",
                            FieldKind::String,
                            json!("sonnet"),
                            &[],
                        ),
                    ],
                )
            },
        ],
        user: FileSettings {
            path: "/home/you/.config/coqo/settings.toml".into(),
            exists: true,
            values: [(THEME.to_owned(), json!("dark"))].into(),
            problems: vec![SettingsProblem {
                key: Some("files.auto_reveel".into()),
                line: Some(7),
                message: "`files.auto_reveel` is not a known setting".into(),
            }],
        },
        workspaces: vec![],
        generation: 1,
    };
    // The tab alone; 1014 px is its width in a 1440 px window (the narrow
    // shots: two columns of about 340 px).
    let shots = [
        ("dark", Appearance::Dark, "appearance", 1200.),
        ("light", Appearance::Light, "appearance", 1200.),
        ("claude-dark", Appearance::Dark, "claude", 1200.),
        ("claude-light", Appearance::Light, "claude", 1200.),
        ("narrow-dark", Appearance::Dark, "claude", 1014.),
        ("narrow-light", Appearance::Light, "claude", 1014.),
        (
            "themes-dark",
            Appearance::Dark,
            crate::themes::page::PAGE,
            1200.,
        ),
        (
            "themes-light",
            Appearance::Light,
            crate::themes::page::PAGE,
            1200.,
        ),
    ];
    let themes = tempfile::tempdir().unwrap();
    std::fs::write(themes.path().join("nord.toml"), NORD).unwrap();
    std::fs::write(
        themes.path().join("paper.toml"),
        "name = \"Paper\"\nappearance = \"light\"\n[colors]\npanel = \"#FFFDF8\"\n\
         sage = \"#2F6B4F\"\nblue = \"#1F5FA8\"\nlavender = \"#7A3FA0\"\nsand = \"#8A5A00\"\n",
    )
    .unwrap();
    let themes = crate::themes::Themes::scan(themes.path());
    for (name, appearance, section, width) in shots {
        let shot = snapshot.clone();
        let themes = themes.clone();
        let image = render_offscreen(appearance, size(width, 720.), move |window, cx| {
            cx.set_global(themes);
            page::init(cx);
            cx.set_global(super::Settings {
                snapshot: Some(shot),
                ..super::Settings::default()
            });
            cx.new(|cx| {
                let mut page = SettingsPage::new_for_tests(window, cx);
                page.select(section, cx);
                page
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-settings-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
    // The theme editor (#812) on Nord-ish, which it makes the theme in use.
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let themes = themes.clone();
        let image = render_offscreen(appearance, size(1200., 900.), move |window, cx| {
            cx.set_global(themes);
            page::init(cx);
            cx.new(|cx| {
                let mut page = crate::themes::page::ThemesPage::new(window, cx);
                page.edit("nord", window, cx);
                page
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-theme-editor-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

#[test]
fn the_rail_settings_button_opens_the_tab_and_brings_it_forward() {
    let mut ui = open_ui("");
    assert!(ui.page().is_none());
    ui.click("settings");
    ui.wait_for("the settings tab", |ui| ui.page().is_some());
    ui.click("settings");
    ui.cx.run_until_parked();
    let tabs = ui.cx.read(|cx| {
        let dock = ui.shell.read(cx).dock().clone();
        let dock = dock.read(cx);
        dock.tree()
            .tabs()
            .into_iter()
            .filter(|t| t.kind == page::KIND)
            .count()
    });
    assert_eq!(tabs, 1);
}

#[test]
fn the_keyboard_page_inside_settings_stays_in_the_window_and_scrolls() {
    let mut ui = open_ui("");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.page().is_some());
    ui.click("settings-nav-keyboard");
    ui.wait_for("the list", |ui| ui.shows("kb-list"));
    let list = ui.frame(|window, _| window.find(name("kb-list")).bounds());
    assert!(list.bottom() <= px(900.), "{list:?}");
    let before = ui.frame(|window, _| window.find(name("kb-search")).bounds());
    ui.frame(|window, cx| {
        window.scroll(
            name("kb-list"),
            coqo_ui::gpui::ScrollDelta::Pixels(Point::new(px(0.), px(-100_000.))),
            cx,
        )
    });
    ui.cx.run_until_parked();
    let after = ui.frame(|window, _| window.find(name("kb-search")).bounds());
    assert_eq!(before, after);
}

#[test]
fn the_terminal_font_is_picked_from_a_dropdown() {
    let missing = "Zzz Not Installed Mono";
    let mut ui = open_ui(&format!("[terminal]\nfont_family = \"{missing}\"\n"));
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-nav-terminal"));
    ui.click("settings-nav-terminal");
    ui.wait_for("the font control", |ui| {
        ui.shows("setting-terminal.font_family")
    });
    // Open: the current value that is not installed stays, first.
    ui.click("setting-terminal.font_family");
    ui.wait_for("the list", |ui| ui.shows("font-choice-0"));
    ui.click("font-show-all");
    // Any installed family is a row after it; picking one saves it and
    // the terminal reads it live.
    let installed = ui.frame(|window, _| {
        let all = fonts::Families::installed(window.text_system());
        all.mono.len() + all.other.len()
    });
    if installed > 0 {
        ui.wait_for("an installed family", |ui| ui.shows("font-choice-1"));
        ui.click("font-choice-1");
        ui.wait_for("the saved family", |ui| {
            ui.cx.read(|cx| {
                super::get(cx)
                    .value(super::TERMINAL_FONT_FAMILY, None)
                    .is_some_and(|v| v.as_str().is_some_and(|s| s != missing && !s.is_empty()))
            })
        });
        assert!(!ui.file().contains(missing), "{}", ui.file());
        assert!(!ui.shows("font-choice-0"));
    }
}

const NORD: &str = "name = \"Nord-ish\"\nappearance = \"dark\"\nauthor = \"Ana\"\n\
                    [colors]\npanel = \"#2E3440\"\npanle = \"#000000\"\n\
                    [syntax]\nkeyword = \"#81A1C1\"\n";

/// Theme files (#811): picked on the Themes page, applied live with their
/// syntax colours, re-applied when edited, copied and deleted.
#[test]
fn theme_files_apply_live_and_can_be_made_and_deleted() {
    use coqo_ui::Rgb;

    let mut ui = open_ui_with_themes("", &[("nord.toml", NORD)]);
    let themes_dir = ui.config.with_file_name(crate::themes::DIR_NAME);
    ui.wait_for("the system theme", |ui| {
        ui.cx.read(|cx| cx.tokens().follows_system())
    });
    ui.frame(|window, cx| {
        window.dispatch_action(
            Box::new(page::OpenSettingsAt {
                section: crate::themes::page::PAGE.into(),
            }),
            cx,
        )
    });
    ui.wait_for("the nord row", |ui| ui.shows("theme-row-nord"));
    assert!(ui.shows("theme-chosen-system"));
    // Its unknown key is a problem on its row; shipped rows can't be deleted.
    assert!(ui.shows("theme-problems-nord"));
    assert!(ui.shows("theme-delete-nord"));
    assert!(!ui.shows("theme-delete-dark"));

    // Picking it applies its colours and its syntax colours, and saves it.
    ui.click("theme-row-nord");
    ui.wait_for("nord in use", |ui| {
        ui.cx.read(|cx| cx.tokens().theme_id == "nord")
    });
    ui.cx.read(|cx| {
        let t = cx.tokens();
        assert_eq!(t.palette.panel, Rgb(0x2E3440));
        assert_eq!(t.palette.text, coqo_ui::Palette::DARK.text);
        assert_eq!(t.syntax.get("keyword"), Some(&Rgb(0x81A1C1)));
        assert_eq!(t.theme_name.as_ref(), "Nord-ish");
    });
    ui.wait_for("the file to say nord", |ui| {
        ui.file().contains("theme = \"nord\"")
    });

    // An edit to its file applies without a restart.
    std::fs::write(
        themes_dir.join("nord.toml"),
        NORD.replace("#2E3440", "#3B4252"),
    )
    .unwrap();
    ui.wait_for("the edited panel", |ui| {
        ui.cx.executor().advance_clock(crate::themes::POLL);
        ui.cx.read(|cx| cx.tokens().palette.panel == Rgb(0x3B4252))
    });

    // New theme: a copy of the one in use, in use at once.
    ui.click("themes-new");
    ui.wait_for("the copy in use", |ui| {
        ui.cx.read(|cx| cx.tokens().theme_id == "nord-ish-copy")
    });
    let copy = themes_dir.join("nord-ish-copy.toml");
    let text = std::fs::read_to_string(&copy).unwrap();
    assert!(text.contains("name = \"Nord-ish copy\""), "{text}");
    assert!(text.contains("panel = \"#3B4252\""), "{text}");
    assert!(text.contains("keyword = \"#81A1C1\""), "{text}");
    ui.cx
        .read(|cx| assert_eq!(cx.tokens().palette.panel, Rgb(0x3B4252)));
    // It opens in the editor; back in the list, it is the chosen row.
    ui.wait_for("its editor", |ui| ui.shows("theme-editor"));
    ui.click("themes-back");
    ui.wait_for("its row", |ui| ui.shows("theme-chosen-nord-ish-copy"));

    // Delete asks once more; deleting the theme in use goes back to System.
    ui.click("theme-delete-nord-ish-copy");
    assert!(copy.exists());
    ui.click("theme-delete-nord-ish-copy");
    assert!(!copy.exists());
    ui.wait_for("the system theme again", |ui| {
        ui.cx.read(|cx| cx.tokens().follows_system()) && !ui.file().contains("theme =")
    });
    assert!(!ui.shows("theme-row-nord-ish-copy"));

    // A theme that isn't there is said so; Coqo uses System.
    std::fs::write(&ui.config, "[appearance]\ntheme = \"gone\"\n").unwrap();
    ui.wait_for("the note", |ui| ui.shows("themes-problems"));
    ui.cx.read(|cx| assert!(cx.tokens().follows_system()));
    assert!(ui.shows("theme-chosen-system"));
}

/// The theme editor (#812): every colour applies as it is typed and is
/// saved to the file; Reset gives the base's colour back; weak text is
/// flagged; shipped themes are duplicated before they are edited.
#[test]
fn the_theme_editor_applies_colours_live_and_saves_them() {
    use coqo_ui::{Palette, Rgb};

    use crate::themes::page::ThemesPage;

    let mut ui = open_ui_with_themes("", &[("nord.toml", NORD)]);
    let themes_dir = ui.config.with_file_name(crate::themes::DIR_NAME);
    let nord = themes_dir.join("nord.toml");
    ui.frame(|window, cx| {
        window.dispatch_action(
            Box::new(page::OpenSettingsAt {
                section: crate::themes::page::PAGE.into(),
            }),
            cx,
        )
    });
    ui.wait_for("the nord row", |ui| ui.shows("theme-row-nord"));
    // Shipped themes are copied first; the user's own are edited.
    assert!(ui.shows("theme-duplicate-dark"));
    assert!(!ui.shows("theme-edit-dark"));
    ui.click("theme-edit-nord");
    ui.wait_for("the editor", |ui| ui.shows("theme-editor"));
    ui.wait_for("nord in use", |ui| {
        ui.cx.read(|cx| cx.tokens().theme_id == "nord")
    });
    let themes_page = ui
        .page()
        .and_then(|p| {
            ui.cx
                .read(|cx| p.read(cx).custom_page_view(crate::themes::page::PAGE))
        })
        .and_then(|v| v.downcast::<ThemesPage>().ok())
        .expect("the themes page");
    let editor = ui
        .cx
        .read(|cx| themes_page.read(cx).editor())
        .expect("an editor");
    assert_eq!(ui.cx.read(|cx| editor.read(cx).id().to_owned()), "nord");
    let input = |ui: &mut Ui, id: &str| {
        ui.cx
            .read(|cx| editor.read(cx).input_for(id))
            .unwrap_or_else(|| panic!("no field {id}"))
    };
    let shown = |ui: &mut Ui, id: &str| {
        let field = input(ui, id);
        ui.cx.read(|cx| field.read(cx).text(cx))
    };
    let type_in = |ui: &mut Ui, id: &str, text: &str| {
        let field = input(ui, id);
        ui.frame(|window, cx| field.update(cx, |i, cx| i.set_text(text.to_owned(), window, cx)));
    };
    // The fields show the theme: its own colour, the base's for the rest.
    assert_eq!(shown(&mut ui, "colors.panel"), "#2E3440");

    // A full colour applies at once and is saved; half a colour is not.
    type_in(&mut ui, "colors.blue", "#12");
    ui.cx.run_until_parked();
    ui.cx
        .read(|cx| assert_eq!(cx.tokens().palette.blue, Palette::DARK.blue));
    type_in(&mut ui, "colors.blue", "#123456");
    ui.wait_for("the new blue", |ui| {
        ui.cx.read(|cx| cx.tokens().palette.blue == Rgb(0x123456))
    });
    let text = std::fs::read_to_string(&nord).unwrap();
    assert!(text.contains("blue = \"#123456\""), "{text}");
    assert!(text.contains("author = \"Ana\""), "{text}");

    // Syntax colours too.
    type_in(&mut ui, "syntax.string", "#ABCDEF");
    ui.wait_for("the new string colour", |ui| {
        ui.cx
            .read(|cx| cx.tokens().syntax.get("string") == Some(&Rgb(0xABCDEF)))
    });

    // Weak text is flagged with its worst pair.
    assert!(!ui.shows("theme-contrast-text"));
    type_in(&mut ui, "colors.text", "#3A3B42");
    ui.wait_for("the contrast warning", |ui| ui.shows("theme-contrast-text"));

    // Reset removes the key: the base's colour is back, in the field too.
    ui.click("theme-reset-colors.panel");
    ui.wait_for("the base panel", |ui| {
        ui.cx
            .read(|cx| cx.tokens().palette.panel == Palette::DARK.panel)
    });
    assert!(!std::fs::read_to_string(&nord).unwrap().contains("panel ="));
    assert_eq!(shown(&mut ui, "colors.panel"), Palette::DARK.panel.hex());

    // Name and base.
    let name = ui.cx.read(|cx| editor.read(cx).name_input());
    ui.frame(|window, cx| name.update(cx, |i, cx| i.set_text("Nord at noon", window, cx)));
    ui.click("theme-base-light");
    ui.wait_for("the light base", |ui| {
        ui.cx.read(|cx| {
            cx.tokens().appearance == coqo_ui::Appearance::Light
                && cx.tokens().theme_name == "Nord at noon"
        })
    });
    let text = std::fs::read_to_string(&nord).unwrap();
    assert!(text.contains("appearance = \"light\""), "{text}");
    assert!(text.contains("name = \"Nord at noon\""), "{text}");

    // Back to the list; Duplicate on a shipped theme opens a copy.
    ui.click("themes-back");
    ui.wait_for("the list", |ui| ui.shows("theme-row-nord"));
    ui.click("theme-duplicate-light");
    ui.wait_for("the copy's editor", |ui| ui.shows("theme-editor"));
    ui.wait_for("the copy in use", |ui| {
        ui.cx.read(|cx| cx.tokens().theme_id == "zen-light-copy")
    });
    assert!(themes_dir.join("zen-light-copy.toml").exists());
}

/// The theme editor writes the file and reads the folder off the UI thread
/// (#891): a burst of keystrokes leaves the file alone until the UI is
/// idle, then the file has the last of them, even when that is the value
/// the theme had before the burst.
#[test]
fn the_theme_editor_writes_in_the_background_and_keeps_the_last_value() {
    use crate::themes::page::ThemesPage;

    let mut ui = open_ui_with_themes("", &[("nord.toml", NORD)]);
    let nord = ui
        .config
        .with_file_name(crate::themes::DIR_NAME)
        .join("nord.toml");
    ui.frame(|window, cx| {
        window.dispatch_action(
            Box::new(page::OpenSettingsAt {
                section: crate::themes::page::PAGE.into(),
            }),
            cx,
        )
    });
    ui.wait_for("the nord row", |ui| ui.shows("theme-row-nord"));
    ui.click("theme-edit-nord");
    ui.wait_for("the editor", |ui| ui.shows("theme-editor"));
    let editor = ui
        .page()
        .and_then(|p| {
            ui.cx
                .read(|cx| p.read(cx).custom_page_view(crate::themes::page::PAGE))
        })
        .and_then(|v| v.downcast::<ThemesPage>().ok())
        .and_then(|page| ui.cx.read(|cx| page.read(cx).editor()))
        .expect("an editor");
    let (name, panel) = ui.cx.read(|cx| {
        let editor = editor.read(cx);
        (
            editor.name_input(),
            editor.input_for("colors.panel").unwrap(),
        )
    });

    // One burst: every keystroke of a new name, then the old one back; a
    // new panel colour, then the old one back.
    ui.frame(|window, cx| {
        for text in ["Nord-ish!", "Nord-ish!!", "Nord-ish!", "Nord-ish"] {
            name.update(cx, |i, cx| i.set_text(text, window, cx));
        }
        for text in ["#111111", "#2E3440"] {
            panel.update(cx, |i, cx| i.set_text(text, window, cx));
        }
    });
    // Nothing was written on the UI thread.
    assert_eq!(std::fs::read_to_string(&nord).unwrap(), NORD);

    ui.cx.run_until_parked();
    let text = std::fs::read_to_string(&nord).unwrap();
    assert!(text.contains("name = \"Nord-ish\""), "{text}");
    assert!(text.contains("panel = \"#2E3440\""), "{text}");
    ui.wait_for("the theme as it was", |ui| {
        ui.cx.read(|cx| {
            cx.tokens().theme_name == "Nord-ish"
                && cx.tokens().palette.panel == coqo_ui::Rgb(0x2E3440)
        })
    });
}

/// Installing a theme from a link (#813), against a stand-in for the
/// daemon's `themes/download` (its own tests fetch from a local server):
/// a GitHub page becomes its raw file, the theme is saved with its link and
/// applied, Update fetches it again, Share copies the file, and a link
/// that isn't a theme installs nothing.
#[test]
fn a_theme_is_installed_from_a_link_updated_and_shared() {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use coqo_ui::Rgb;
    use coqo_ui::gpui::Task;

    use crate::themes::page::ThemesPage;

    let mut ui = open_ui_with_themes("", &[]);
    let themes_dir = ui.config.with_file_name(crate::themes::DIR_NAME);
    let raw = "https://raw.githubusercontent.com/ana/themes/main/nord.toml";
    let served: Rc<RefCell<HashMap<String, String>>> = Rc::default();
    served.borrow_mut().insert(raw.into(), NORD.into());
    served.borrow_mut().insert(
        "https://example.com/readme.toml".into(),
        "title = \"hi\"\n".into(),
    );
    let asked: Rc<RefCell<Vec<String>>> = Rc::default();
    {
        let (served, asked) = (served.clone(), asked.clone());
        ui.cx.update(|cx| {
            crate::themes::install::set_fetch(
                Rc::new(move |url: String, _: &mut App| {
                    asked.borrow_mut().push(url.clone());
                    Task::ready(
                        served
                            .borrow()
                            .get(&url)
                            .cloned()
                            .ok_or_else(|| "Couldn't get it: 404.".to_owned()),
                    )
                }),
                cx,
            )
        });
    }
    ui.frame(|window, cx| {
        window.dispatch_action(
            Box::new(page::OpenSettingsAt {
                section: crate::themes::page::PAGE.into(),
            }),
            cx,
        )
    });
    ui.wait_for("the page", |ui| ui.shows("themes-install"));
    let themes_page = ui
        .page()
        .and_then(|p| {
            ui.cx
                .read(|cx| p.read(cx).custom_page_view(crate::themes::page::PAGE))
        })
        .and_then(|v| v.downcast::<ThemesPage>().ok())
        .expect("the themes page");
    let install = |ui: &mut Ui, link: &str| {
        ui.click("themes-install");
        let input = ui
            .cx
            .read(|cx| themes_page.read(cx).install_input())
            .expect("the URL field");
        ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text(link.to_owned(), window, cx)));
        ui.click("themes-install-go");
    };

    // Not a theme, or not https: an error under the field, nothing saved.
    install(&mut ui, "https://example.com/readme.toml");
    ui.wait_for("the error", |ui| ui.shows("themes-install-error"));
    assert!(ui.shows("themes-install-url"));
    ui.click("themes-install-cancel");
    install(&mut ui, "http://example.com/nord.toml");
    ui.wait_for("the https error", |ui| ui.shows("themes-install-error"));
    ui.click("themes-install-cancel");
    assert_eq!(std::fs::read_dir(&themes_dir).unwrap().count(), 0);

    // A GitHub file page: its raw file is fetched, saved with its link and
    // applied; the field closes.
    let link = "https://github.com/ana/themes/blob/main/nord.toml";
    install(&mut ui, link);
    ui.wait_for("nord-ish in use", |ui| {
        ui.cx.read(|cx| cx.tokens().theme_id == "nord-ish")
    });
    assert_eq!(asked.borrow().last().map(String::as_str), Some(raw));
    ui.wait_for("the field to close", |ui| !ui.shows("themes-install-url"));
    let path = themes_dir.join("nord-ish.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains(&format!("source = \"{link}\"")), "{text}");
    // Installed themes are updated, not edited in place.
    assert!(ui.shows("theme-update-nord-ish"));
    assert!(ui.shows("theme-duplicate-nord-ish"));
    assert!(!ui.shows("theme-edit-nord-ish"));

    // Update fetches it again.
    served
        .borrow_mut()
        .insert(raw.into(), NORD.replace("#2E3440", "#3B4252"));
    ui.click("theme-update-nord-ish");
    ui.wait_for("the updated panel", |ui| {
        ui.cx.read(|cx| cx.tokens().palette.panel == Rgb(0x3B4252))
    });
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("source = ")
    );

    // Share copies the file.
    ui.click("theme-share-nord-ish");
    let copied = ui
        .cx
        .read_from_clipboard()
        .and_then(|c| c.text())
        .unwrap_or_default();
    assert!(copied.contains("name = \"Nord-ish\""), "{copied}");
    assert!(copied.contains("#3B4252"), "{copied}");
}

/// A snapshot the daemon read before a write reached it can land after the
/// write was applied in the UI: the write stays applied over it until the
/// daemon answers the write (#698). The palette's auto-reveal toggle read
/// the old value from such a snapshot and wrote it back.
#[test]
fn a_snapshot_older_than_a_write_does_not_undo_it() {
    use coqo_protocol::methods::settings::{
        FieldInfo, FieldKind, FieldScope, FileSettings, GetResult, SectionInfo,
    };
    use serde_json::json;

    let snapshot = |auto_reveal: Option<bool>| GetResult {
        sections: vec![SectionInfo {
            id: "files".into(),
            title: "Files".into(),
            description: None,
            notice: None,
            order: None,
            provider: "test".into(),
            fields: vec![FieldInfo {
                key: AUTO_REVEAL.into(),
                title: "Auto-reveal".into(),
                description: String::new(),
                kind: FieldKind::Boolean,
                default: json!(false),
                values: vec![],
                minimum: None,
                maximum: None,
                scope: FieldScope::Workspace,
            }],
        }],
        user: FileSettings {
            values: auto_reveal
                .map(|on| (AUTO_REVEAL.to_owned(), json!(on)))
                .into_iter()
                .collect(),
            ..FileSettings::default()
        },
        ..GetResult::default()
    };
    let mut settings = super::Settings::default();
    settings.receive(snapshot(None));
    assert!(!settings.bool(AUTO_REVEAL, None));

    let on = settings.start_write(AUTO_REVEAL, Some(json!(true)), None);
    assert!(settings.bool(AUTO_REVEAL, None));
    // Read before the write reached the daemon.
    settings.receive(snapshot(None));
    assert!(settings.bool(AUTO_REVEAL, None), "the write was undone");

    // Two writes in flight apply in the order they were made.
    let off = settings.start_write(AUTO_REVEAL, Some(json!(false)), None);
    settings.receive(snapshot(None));
    assert!(!settings.bool(AUTO_REVEAL, None));
    settings.written(on);
    settings.receive(snapshot(Some(true)));
    assert!(
        !settings.bool(AUTO_REVEAL, None),
        "the later write was undone"
    );

    // Once answered, the daemon's snapshot is the truth again (a failed
    // write's value goes).
    settings.written(off);
    settings.receive(snapshot(Some(true)));
    assert!(settings.bool(AUTO_REVEAL, None));
}

#[test]
fn a_section_and_a_page_with_the_same_id_give_one_entry() {
    use coqo_protocol::methods::settings::{GetResult, SectionInfo};

    let section = |id: &str, title: &str, order: i32| SectionInfo {
        id: id.into(),
        title: title.into(),
        description: None,
        notice: None,
        order: Some(order),
        provider: String::new(),
        fields: Vec::new(),
    };
    let snapshot = GetResult {
        sections: vec![section("files", "Files", 10), section("mods", "Mods", 41)],
        user: Default::default(),
        workspaces: Vec::new(),
        generation: 1,
    };
    let cx = TestAppContext::single();
    let ids = cx.update(|cx| {
        page::register_page(
            cx,
            page::CustomPage::new("mods", "Mods", 40, |_, _| unreachable!("not built here")),
        );
        page::nav_entries(Some(&snapshot), cx)
            .iter()
            .map(|e| (e.id().to_string(), matches!(e, page::NavEntry::Page { .. })))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        ids,
        [("files".to_owned(), false), ("mods".to_owned(), true)],
        "the page owns the entry"
    );
}

#[test]
fn dragging_the_section_list_edge_resizes_it_within_limits() {
    let mut ui = open_ui("");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-nav-list"));
    let width =
        |ui: &mut Ui| ui.frame(|w, _| w.find(name("settings-nav-list")).bounds().size.width);
    let handle =
        |ui: &mut Ui| ui.frame(|w, _| w.find(name("settings-nav-handle")).bounds().center());
    let drag = |ui: &mut Ui, to: f32| {
        let from = handle(ui);
        ui.frame(|w, cx| w.drag(from, Point::new(px(to), from.y), cx));
        ui.cx.run_until_parked();
    };
    // The list is the panel's 240 px less its padding.
    let default = width(&mut ui);
    let from = handle(&mut ui);
    drag(&mut ui, from.x.as_f32() + 100.);
    assert!((width(&mut ui) - (default + px(100.))).abs() <= px(1.));
    drag(&mut ui, 2.);
    assert!(
        (width(&mut ui) - (default - px(80.))).abs() <= px(1.),
        "narrowest: 160 px"
    );
    drag(&mut ui, 1400.);
    assert!(
        (width(&mut ui) - (default + px(180.))).abs() <= px(1.),
        "widest: 420 px"
    );
}

// ---- the one-page layout (declutter) -------------------------------------------

/// The Claude Code and Codex sections say on screen that a change applies
/// once the daemon restarts: a notice of the section's own, beside its title,
/// not a sentence of the description (the sign-in text, the tooltip).
#[test]
fn a_section_notice_shows_beside_the_title() {
    let mut ui = open_ui("");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-section-claude"));
    let snapshot = ui
        .cx
        .read(|cx| super::get(cx).snapshot().cloned())
        .expect("the schema");
    let mut with_notice = 0;
    for section in &snapshot.sections {
        let note = format!("settings-section-note-{}", section.id);
        let shown = ui.shows(&format!("settings-section-{}", section.id));
        match &section.notice {
            Some(notice) => {
                with_notice += 1;
                assert!(notice.contains("restart"), "{}: {notice}", section.id);
                assert!(
                    !section
                        .description
                        .as_deref()
                        .unwrap_or_default()
                        .contains("restart"),
                    "{}: the restart sentence left the description",
                    section.id
                );
                if shown {
                    assert!(ui.shows(&note), "{} shows its notice", section.id);
                }
            }
            None => assert!(!ui.shows(&note), "{} has no notice", section.id),
        }
    }
    let claude = snapshot.sections.iter().find(|s| s.id == "claude").unwrap();
    assert_eq!(
        claude.description.as_deref(),
        Some("Coqo starts your own, unmodified Claude Code and you sign in there (claude /login).")
    );
    assert!(with_notice >= 1);
}

#[test]
fn sections_fill_the_columns_without_splitting_and_in_order() {
    assert_eq!(page::column_of(&[3, 3, 3], 1), [0, 0, 0]);
    // The next section goes to the shorter column.
    assert_eq!(page::column_of(&[6, 3, 3, 3], 2), [0, 1, 1, 0]);
    assert_eq!(page::column_of(&[3, 3, 3], 2), [0, 1, 0]);
    assert!(page::column_of(&[], 2).is_empty());
}

#[test]
fn every_schema_section_is_on_the_page_and_rows_do_not_overlap() {
    let mut ui = open_ui("");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-nav-files"));
    let snapshot = ui
        .cx
        .read(|cx| super::get(cx).snapshot().cloned())
        .expect("the schema");
    // The schema's sections that are not a page of their own.
    let sections: Vec<_> = ui.cx.read(|cx| {
        let ids: Vec<String> = page::nav_entries(Some(&snapshot), cx)
            .iter()
            .filter(|e| matches!(e, page::NavEntry::Section { .. }))
            .map(|e| e.id().to_string())
            .collect();
        snapshot
            .sections
            .iter()
            .filter(|s| ids.contains(&s.id))
            .cloned()
            .collect()
    });
    assert!(sections.len() >= 5, "{} sections", sections.len());
    ui.wait_for("the sections", |ui| {
        sections
            .iter()
            .all(|s| ui.shows(&format!("settings-section-{}", s.id)))
    });
    // A 1440 x 900 window has two columns (board 8); a section sits wholly
    // in one of them, and its rows fit.
    ui.wait_for("two columns", |ui| ui.shows("settings-column-1"));
    rows_fit(&mut ui, &sections);
    // At the narrowest main column that has two (the section list dragged
    // wider until it is), they still fit.
    let main = |ui: &mut Ui| ui.frame(|w, _| w.find(name("settings-sections")).bounds().size.width);
    let handle =
        |ui: &mut Ui| ui.frame(|w, _| w.find(name("settings-nav-handle")).bounds().center());
    let shrink = main(&mut ui).as_f32() - page::TWO_COLUMNS_FROM;
    assert!(
        shrink > 0.,
        "the 1440 px window is over the threshold by {shrink}"
    );
    let from = handle(&mut ui);
    ui.frame(|w, cx| w.drag(from, Point::new(from.x + px(shrink), from.y), cx));
    ui.cx.run_until_parked();
    ui.wait_for("the narrowest two columns", |ui| {
        (main(ui).as_f32() - page::TWO_COLUMNS_FROM).abs() <= 1.
    });
    ui.wait_for("two columns", |ui| ui.shows("settings-column-1"));
    rows_fit(&mut ui, &sections);
    // Narrower, one column.
    let from = handle(&mut ui);
    ui.frame(|w, cx| w.drag(from, Point::new(from.x + px(20.), from.y), cx));
    ui.cx.run_until_parked();
    ui.wait_for("one column", |ui| !ui.shows("settings-column-1"));
    rows_fit(&mut ui, &sections);
}

/// Every section of `sections` sits wholly in one column, and on each row
/// the title and the control are side by side: they don't overlap, the
/// control is whole and inside the column, a single-line field keeps at
/// least its narrowest width and the title at least its least.
fn rows_fit(ui: &mut Ui, sections: &[coqo_protocol::methods::settings::SectionInfo]) {
    use coqo_protocol::methods::settings::FieldKind;
    let columns: Vec<_> = (0..2)
        .filter_map(|ix| ui.frame(|w, _| w.try_find(name(&format!("settings-column-{ix}")))))
        .map(|c| c.bounds())
        .collect();
    for section in sections {
        let bounds = ui.frame(|w, _| {
            w.find(name(&format!("settings-section-{}", section.id)))
                .bounds()
        });
        assert!(
            columns
                .iter()
                .any(|c| bounds.left() >= c.left() && bounds.right() <= c.right() + px(1.)),
            "{} is inside one column: {bounds:?} in {columns:?}",
            section.id
        );
        // One line per setting: the title and the control never overlap.
        for field in &section.fields {
            let key = &field.key;
            let title = ui.frame(|w, _| w.try_find(name(&format!("setting-title-{key}"))));
            let mut controls = vec![format!("setting-{key}"), format!("setting-edit-{key}")];
            controls.extend(field.values.iter().map(|v| format!("setting-{key}-{v}")));
            let Some(title) = title else { continue };
            let column = columns
                .iter()
                .rfind(|c| title.bounds().left() >= c.left() - px(1.))
                .copied()
                .unwrap();
            assert!(
                title.bounds().size.width >= px(page::TITLE_MIN - 1.),
                "{key}: the title keeps its least, {:?}",
                title.bounds()
            );
            for id in controls {
                let Some(control) = ui.frame(|w, _| w.try_find(name(&id))) else {
                    continue;
                };
                if id == format!("setting-{key}") && field.kind == FieldKind::Text {
                    continue; // a text field opens under its row, full width
                }
                let (t, c) = (title.bounds(), control.bounds());
                assert!(!t.intersects(&c), "{key}: title {t:?} overlaps {id} {c:?}");
                assert!(
                    c.right() <= column.right() + px(1.),
                    "{key}: {id} {c:?} leaves its column {column:?}"
                );
                if id == format!("setting-{key}")
                    && key != super::THEME // a link to the Themes page
                    && matches!(
                        field.kind,
                        FieldKind::String
                            | FieldKind::Integer
                            | FieldKind::Number
                            | FieldKind::StringList
                    )
                {
                    assert!(
                        c.size.width >= px(page::FIELD_MIN - 1.),
                        "{key}: the field is clipped to {c:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_list_scrolls_the_page_to_a_section() {
    let mut ui = open_ui("");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-nav-updates"));
    ui.click("settings-nav-updates");
    let in_view = |ui: &mut Ui| {
        ui.frame(|w, _| {
            let main = w.find(name("settings-main")).bounds();
            let section = w.find(name("settings-section-updates")).bounds();
            section.top() >= main.top() - px(1.) && section.top() < main.bottom()
        })
    };
    ui.wait_for("the section to come into view", |ui| in_view(ui));
    // The list highlights it, though the page can't bring it to the top.
    let page = ui.page().unwrap();
    ui.wait_for("the section highlighted", |ui| {
        ui.cx.read(|cx| page.read(cx).highlighted()).as_deref() == Some("updates")
    });
}

/// While the page scrolls, the list highlights the section in view, not
/// the one clicked last; a page of its own is highlighted while shown.
#[test]
fn the_list_highlights_the_section_in_view() {
    let mut ui = open_ui("");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-section-files"));
    let page = ui.page().unwrap();
    let highlighted = |ui: &mut Ui| {
        ui.cx
            .read(|cx| page.read(cx).highlighted())
            .map(|s| s.to_string())
    };
    // At the top, the first section.
    ui.wait_for("the first section", |ui| {
        highlighted(ui).as_deref() == Some("appearance")
    });
    // Clicked: scrolled to and highlighted.
    ui.click("settings-nav-git");
    ui.wait_for("git highlighted", |ui| {
        highlighted(ui).as_deref() == Some("git")
    });
    // Scrolled by the wheel: the section whose header is at or above the
    // view's top, nearest it.
    let expected = |ui: &mut Ui| {
        let order: Vec<String> = ui.cx.read(|cx| {
            page::nav_entries(super::get(cx).snapshot(), cx)
                .iter()
                .filter(|e| matches!(e, page::NavEntry::Section { .. }))
                .map(|e| e.id().to_string())
                .collect()
        });
        ui.frame(|w, _| {
            let view = w.find(name("settings-main")).bounds();
            let places: Vec<_> = order
                .iter()
                .filter_map(|id| {
                    let b = w
                        .try_find(name(&format!("settings-section-{id}")))?
                        .bounds();
                    Some((
                        id.clone().into(),
                        page::Place {
                            top: (b.top() - view.top()).as_f32(),
                            bottom: (b.bottom() - view.top()).as_f32(),
                        },
                    ))
                })
                .collect();
            page::spy(&places, view.size.height.as_f32()).map(|s| s.to_string())
        })
    };
    // A negative delta scrolls down; the last goes back to the top.
    for delta in [-120., -400., 250., -100_000., 100_000.] {
        ui.frame(|window, cx| {
            window.scroll(
                name("settings-main"),
                coqo_ui::gpui::ScrollDelta::Pixels(Point::new(px(0.), px(delta))),
                cx,
            )
        });
        ui.cx.run_until_parked();
        ui.wait_for("the section in view", |ui| {
            let want = expected(ui);
            want.is_some() && highlighted(ui) == want
        });
    }
    assert_eq!(highlighted(&mut ui).as_deref(), Some("appearance"));
    // A page of its own.
    ui.click("settings-nav-keyboard");
    ui.wait_for("the page highlighted", |ui| {
        highlighted(ui).as_deref() == Some("keyboard")
    });
}

#[test]
fn the_spy_takes_the_header_nearest_above_the_top_else_the_first_visible() {
    let at = |id: &str, top: f32, bottom: f32| (id.into(), page::Place { top, bottom });
    // Nothing scrolled past: the first visible.
    let places = [at("a", 18., 200.), at("b", 222., 400.), at("c", 18., 300.)];
    assert_eq!(page::spy(&places, 600.).as_deref(), Some("a"));
    // Two headers above the top: the one nearest it.
    let places = [
        at("a", -300., 100.),
        at("b", -40., 60.),
        at("c", 120., 500.),
    ];
    assert_eq!(page::spy(&places, 600.).as_deref(), Some("b"));
    // A section scrolled wholly past doesn't count.
    let places = [
        at("a", -300., 100.),
        at("b", -200., -20.),
        at("c", 80., 500.),
    ];
    assert_eq!(page::spy(&places, 600.).as_deref(), Some("a"));
    // Only below the top: the first visible in order.
    let places = [
        at("a", -900., -500.),
        at("b", 40., 300.),
        at("c", 20., 300.),
    ];
    assert_eq!(page::spy(&places, 600.).as_deref(), Some("b"));
    assert_eq!(page::spy(&[], 600.), None);
}

#[test]
fn reset_is_an_icon_only_while_the_file_sets_the_value() {
    let mut ui = open_ui("[files]\nauto_reveal = true\n");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-nav-files"));
    ui.click("settings-nav-files");
    ui.wait_for("the reset icon", |ui| {
        ui.shows("setting-reset-files.auto_reveal")
    });
    assert!(!ui.shows("setting-reset-appearance.theme"));
    ui.click("setting-reset-files.auto_reveal");
    ui.wait_for("the key gone from the file", |ui| {
        !ui.file().contains("auto_reveal")
    });
    ui.wait_for("the icon gone", |ui| {
        !ui.shows("setting-reset-files.auto_reveal")
    });
}

#[test]
fn a_folded_text_setting_shows_when_it_is_edited() {
    let mut ui = open_ui("");
    ui.frame(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
    ui.wait_for("the settings tab", |ui| ui.shows("settings-nav-git"));
    ui.click("settings-nav-git");
    ui.wait_for("the edit button", |ui| {
        ui.shows(&format!("setting-edit-{GIT_TEXT}"))
    });
    assert!(!ui.shows(&format!("setting-edited-{GIT_TEXT}")));
    ui.cx
        .update(|cx| super::set_local(cx, GIT_TEXT, "my own prompt"));
    ui.wait_for("the edited mark while folded", |ui| {
        ui.shows(&format!("setting-edited-{GIT_TEXT}")) && !ui.shows(&format!("setting-{GIT_TEXT}"))
    });
}
