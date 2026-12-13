// SPDX-License-Identifier: Apache-2.0

//! The command palette in a workbench window: fuzzy search, running a
//! command where the focus was, commands of other contexts hidden, typing
//! that never fires a shortcut, and the user's keybindings.

use std::{cell::RefCell, rc::Rc};

use coqo_ui::{
    Appearance,
    dock::{AnyTab, TabItem, store::MemoryLayoutStore},
    gpui::{
        self, AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, FocusHandle,
        Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Point, Render,
        SharedString, Styled as _, Window, WindowBounds, WindowOptions, div, point, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::{Command, CommandFiles, CommandRegistry, OPEN_COMMANDS_KEY, OPEN_SEARCH_KEY, register};
use crate::shell::{DEFAULT_WORKSPACE, Shell};
use coqo_ui::widgets::TestSupportExt as _;

gpui::actions!(palette_test, [Say, Probe, Plain]);

/// A tab with its own key context, `Probe`, that counts [`Probe`]s.
struct ProbeTab {
    focus: FocusHandle,
    probes: Rc<RefCell<usize>>,
}

impl TabItem for ProbeTab {
    fn kind(&self) -> SharedString {
        "probe".into()
    }
    fn title(&self, _: &App) -> SharedString {
        "Probe".into()
    }
    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Focusable for ProbeTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ProbeTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("probe-tab")
            .test_support()
            .key_context("Probe")
            .track_focus(&self.focus)
            // Like an editor: a click puts the focus in it.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
            )
            .on_action(cx.listener(|this, _: &Probe, _, _| *this.probes.borrow_mut() += 1))
            .size_full()
            .child("probe")
    }
}

#[derive(Default, Clone)]
struct Counts {
    say: Rc<RefCell<usize>>,
    plain: Rc<RefCell<usize>>,
    probe: Rc<RefCell<usize>>,
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    counts: Counts,
}

fn test_commands() -> Vec<Command> {
    vec![
        Command::new("test.say", "Say something", "Test", Say).key("ctrl-alt-s"),
        Command::new("test.probe", "Poke the probe", "Test", Probe).context("Probe"),
        Command::new("test.plain", "Plain key", "Test", Plain).key("g"),
    ]
}

fn open_ui() -> Ui {
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let counts = Counts::default();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        crate::workspace::init(None, cx);
        crate::shell::init(cx);
        register(cx, test_commands());
        let (say, plain) = (counts.say.clone(), counts.plain.clone());
        cx.on_action(move |_: &Say, _| *say.borrow_mut() += 1);
        cx.on_action(move |_: &Plain, _| *plain.borrow_mut() += 1);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1440.), px(900.)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            cx.new(|cx| {
                Shell::new(
                    Rc::new(MemoryLayoutStore::default()),
                    DEFAULT_WORKSPACE,
                    window,
                    cx,
                )
            })
        })
        .expect("open shell window")
    });
    let mut ui = Ui {
        cx,
        window,
        shell,
        counts,
    };
    ui.settle();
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

    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.frame(|_, _| ());
        }
    }

    fn press(&mut self, keys: &str) {
        for k in keys.split_whitespace() {
            self.frame(|window, cx| window.press(k, cx));
            self.cx.run_until_parked();
        }
        self.settle();
    }

    fn type_text(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(self.window, keys);
        self.settle();
    }

    fn palette_open(&mut self) -> bool {
        self.cx.read(|cx| self.shell.read(cx).palette().is_some())
    }

    /// The ids the palette lists, in order.
    fn listed(&mut self) -> Vec<String> {
        self.cx.read(|cx| {
            self.shell
                .read(cx)
                .palette()
                .map(|p| {
                    p.read(cx)
                        .items()
                        .iter()
                        .map(|i| i.id.to_string())
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    fn item(&mut self, id: &str) -> Option<super::PaletteItem> {
        self.cx.read(|cx| {
            let palette = self.shell.read(cx).palette()?.read(cx);
            palette.items().iter().find(|i| i.id == id).cloned()
        })
    }

    fn open_probe(&mut self) -> (FocusHandle, Rc<RefCell<usize>>) {
        let probes = self.counts.probe.clone();
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        let counted = probes.clone();
        let handle = self.frame(move |window, cx| {
            let focus = cx.focus_handle();
            let handle = focus.clone();
            let tab = AnyTab::new(cx.new(|_| ProbeTab {
                focus,
                probes: counted,
            }));
            dock.update(cx, |dock, cx| dock.open_tab(tab, window, cx));
            handle
        });
        self.settle();
        (handle, probes)
    }
}

#[test]
fn a_mouse_down_outside_closes_the_palette() {
    let mut ui = open_ui();
    for target in [
        "workspace-name",
        "sidebar",
        "main",
        "status-bar",
        "workspace-rail",
        // The search that opened it: the click closes it, and does not
        // open it again.
        "commands-button",
    ] {
        ui.press(OPEN_SEARCH_KEY);
        assert!(ui.palette_open(), "open before {target}");
        ui.frame(|window, cx| {
            let id = gpui::ElementId::Name(target.into());
            if target == "main" {
                // The palette hangs over the middle of the main area: press
                // near its bottom, outside the palette.
                let size = window.find(target).bounds().size;
                window.click_at(id, point(size.width / 2., size.height - px(20.)), cx);
            } else {
                window.click(id, cx);
            }
        });
        ui.settle();
        assert!(!ui.palette_open(), "{target}");
    }
}

#[test]
fn a_click_inside_the_palette_keeps_it_open() {
    let mut ui = open_ui();
    ui.press(OPEN_SEARCH_KEY);
    ui.frame(|window, cx| {
        window.click_at(
            gpui::ElementId::Name("command-palette".into()),
            point(px(3.), px(3.)),
            cx,
        )
    });
    ui.settle();
    assert!(ui.palette_open());
}

#[test]
fn the_outside_click_still_lands_on_its_target() {
    let mut ui = open_ui();
    let (probe, probes) = ui.open_probe();
    ui.press(OPEN_SEARCH_KEY);
    assert!(ui.palette_open());
    // Low in the tab, clear of the palette.
    ui.frame(|window, cx| {
        window.click_at(
            gpui::ElementId::Name("probe-tab".into()),
            point(px(500.), px(600.)),
            cx,
        )
    });
    ui.settle();
    assert!(!ui.palette_open());
    // The focus is on what was clicked, not where it was before.
    assert!(ui.frame(|window, _| probe.is_focused(window)));
    assert_eq!(*probes.borrow(), 0);
}

/// Whether the rail's alert center is showing.
fn alerts_show(ui: &mut Ui) -> bool {
    ui.frame(|window, _| window.try_find("alerts-center").is_some())
}

#[test]
fn a_click_outside_the_alert_center_closes_it_and_one_inside_does_not() {
    let mut ui = open_ui();
    ui.frame(|window, cx| window.click("alerts", cx));
    ui.settle();
    assert!(alerts_show(&mut ui));
    ui.frame(|window, cx| window.click_at("alerts-center", point(px(2.), px(2.)), cx));
    ui.settle();
    assert!(alerts_show(&mut ui), "a click inside keeps it open");
    ui.frame(|window, cx| window.click("workspace-name", cx));
    ui.settle();
    assert!(!alerts_show(&mut ui));
}

#[test]
fn losing_the_window_focus_closes_the_alert_center() {
    let mut ui = open_ui();
    ui.frame(|window, cx| window.click("alerts", cx));
    ui.settle();
    assert!(alerts_show(&mut ui));
    let shell = ui.shell.clone();
    ui.frame(|window, cx| shell.update(cx, |shell, cx| shell.window_deactivated(window, cx)));
    ui.settle();
    assert!(!alerts_show(&mut ui));
}

#[test]
fn losing_the_window_focus_closes_the_palette() {
    let mut ui = open_ui();
    ui.press(OPEN_SEARCH_KEY);
    assert!(ui.palette_open());
    let shell = ui.shell.clone();
    ui.frame(|window, cx| shell.update(cx, |shell, cx| shell.window_deactivated(window, cx)));
    ui.settle();
    assert!(!ui.palette_open());
}

#[test]
fn the_palette_runs_a_fuzzy_match_where_the_focus_was() {
    let mut ui = open_ui();
    ui.press(OPEN_COMMANDS_KEY);
    assert!(ui.palette_open());
    let text = ui.cx.read(|cx| {
        let palette = ui.shell.read(cx).palette().unwrap().read(cx);
        (palette.text(cx), palette.mode())
    });
    assert_eq!(text, (">".to_owned(), Some(">")));
    let all = ui.listed();
    assert!(all.contains(&"test.say".to_owned()), "{all:?}");
    // Only works in the probe tab, and the focus is elsewhere.
    assert!(!all.contains(&"test.probe".to_owned()), "{all:?}");
    // The palette's own openers aren't listed.
    assert!(!all.contains(&super::OPEN_COMMANDS.to_owned()), "{all:?}");

    ui.type_text("s a y s m");
    assert_eq!(ui.listed().first().map(String::as_str), Some("test.say"));
    let item = ui.item("test.say").unwrap();
    assert_eq!(item.title, "Say something");
    assert_eq!(item.prefix.as_deref(), Some("Test"));
    assert!(!item.highlights.is_empty());
    let keys = if cfg!(target_os = "macos") {
        "⌃⌥S"
    } else {
        "Ctrl Alt S"
    };
    assert_eq!(item.keys.as_deref(), Some(keys));

    ui.press("enter");
    assert!(!ui.palette_open());
    assert_eq!(*ui.counts.say.borrow(), 1);
    // The focus went back to the dock.
    let dock_focused = ui.frame(|window, cx| {
        let dock = Shell::of_window(window.window_handle(), cx).unwrap();
        let focus = dock.read(cx).dock().read(cx).focus_handle(cx);
        focus.contains_focused(window, cx)
    });
    assert!(dock_focused);

    // Recently used comes first next time.
    ui.press(OPEN_COMMANDS_KEY);
    assert_eq!(ui.listed().first().map(String::as_str), Some("test.say"));
    assert!(ui.item("test.say").unwrap().recent);
    ui.press("escape");
    assert!(!ui.palette_open());
    assert_eq!(*ui.counts.say.borrow(), 1);

    // In the probe tab, its command is there and runs in the tab.
    ui.open_probe();
    ui.press(OPEN_COMMANDS_KEY);
    assert!(ui.listed().contains(&"test.probe".to_owned()));
    ui.type_text("p o k e");
    assert_eq!(ui.listed().first().map(String::as_str), Some("test.probe"));
    ui.press("enter");
    assert_eq!(*ui.counts.probe.borrow(), 1);
    assert_eq!(
        ui.cx
            .read(|cx| cx.global::<CommandRegistry>().recent().to_vec()),
        vec![SharedString::from("test.probe"), "test.say".into()]
    );
}

#[test]
fn the_header_search_opens_the_default_mode_and_arrows_move() {
    let mut ui = open_ui();
    ui.frame(|window, cx| window.click("commands-button", cx));
    ui.settle();
    assert!(ui.palette_open());
    // The default mode is the file finder (#162); `>` switches to the
    // commands.
    let mode = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            let palette = ui.shell.read(cx).palette().unwrap().read(cx);
            (palette.text(cx), palette.mode())
        })
    };
    assert_eq!(mode(&mut ui), (String::new(), Some("")));
    ui.type_text(">");
    assert_eq!(mode(&mut ui), (">".to_owned(), Some(">")));
    assert!(ui.listed().len() > 3);
    let first = ui.listed()[0].clone();
    let selected = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            ui.shell
                .read(cx)
                .palette()
                .unwrap()
                .read(cx)
                .selected()
                .map(|i| i.id.to_string())
        })
    };
    assert_eq!(selected(&mut ui), Some(first.clone()));
    ui.press("down");
    assert_eq!(selected(&mut ui), Some(ui.listed()[1].clone()));
    ui.press("up up");
    assert_eq!(selected(&mut ui), ui.listed().last().cloned());
    // The search key opens it too, and asked again closes it.
    ui.press("escape");
    ui.press(OPEN_SEARCH_KEY);
    assert!(ui.palette_open());
    ui.press(OPEN_SEARCH_KEY);
    assert!(!ui.palette_open());
}

#[test]
fn a_click_suggests_the_shortcut_in_the_status_bar_and_a_key_does_not() {
    use super::hint::{self, Hint};
    let mut ui = open_ui();
    let mac = cfg!(target_os = "macos");
    let shown = |ui: &mut Ui| {
        let hint = ui.cx.read(hint::shown);
        let drawn = ui.frame(|window, _| window.try_find("shortcut-hint").is_some());
        assert_eq!(hint.is_some(), drawn);
        hint
    };
    let search = Hint {
        title: "Search".into(),
        keys: super::keyfile::display(OPEN_SEARCH_KEY, mac).into(),
    };

    // A click on what the shortcut does: the status bar names it.
    ui.frame(|window, cx| window.click("commands-button", cx));
    ui.settle();
    assert!(ui.palette_open());
    assert_eq!(shown(&mut ui), Some(search));

    // It goes away after a while.
    ui.cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(11));
    ui.settle();
    assert_eq!(shown(&mut ui), None);

    // The shortcut itself suggests nothing.
    ui.press(OPEN_SEARCH_KEY);
    assert!(!ui.palette_open());
    ui.press(OPEN_SEARCH_KEY);
    assert!(ui.palette_open());
    ui.press(OPEN_SEARCH_KEY);
    assert_eq!(shown(&mut ui), None);

    // A command picked in the palette with the mouse: suggested too.
    ui.press(OPEN_COMMANDS_KEY);
    ui.type_text("s a y s m");
    assert_eq!(ui.listed().first().map(String::as_str), Some("test.say"));
    ui.frame(|window, cx| window.click(("palette-item", 0usize), cx));
    ui.settle();
    assert_eq!(*ui.counts.say.borrow(), 1);
    assert_eq!(
        shown(&mut ui),
        Some(Hint {
            title: "Say something".into(),
            keys: super::keyfile::display("ctrl-alt-s", mac).into(),
        })
    );
    // Picked with Enter, a command leaves the last suggestion as it is.
    ui.press(OPEN_COMMANDS_KEY);
    ui.type_text("p l a i n");
    assert_eq!(ui.listed().first().map(String::as_str), Some("test.plain"));
    ui.press("enter");
    assert_eq!(*ui.counts.plain.borrow(), 1);
    assert_eq!(shown(&mut ui).unwrap().title, "Say something");

    // Off in the settings: nothing.
    ui.cx.update(|cx| {
        crate::settings::set_local(cx, crate::settings::SUGGEST_SHORTCUTS, false);
    });
    assert_eq!(shown(&mut ui), None);
    ui.press(OPEN_COMMANDS_KEY);
    ui.type_text("s a y s m");
    ui.frame(|window, cx| window.click(("palette-item", 0usize), cx));
    ui.settle();
    assert_eq!(*ui.counts.say.borrow(), 2);
    assert_eq!(shown(&mut ui), None);
}

/// A mode whose search answers when the test says so.
struct SlowMode {
    answer: Rc<RefCell<Option<futures::channel::oneshot::Sender<Vec<super::PaletteItem>>>>>,
    ran: Rc<RefCell<Vec<String>>>,
}

impl super::PaletteProvider for SlowMode {
    fn prefix(&self) -> &'static str {
        "#"
    }
    fn placeholder(&self) -> SharedString {
        "Slow".into()
    }
    fn search(
        &self,
        _: &str,
        _: &super::PaletteScope,
        cx: &mut App,
    ) -> gpui::Task<Vec<super::PaletteItem>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        *self.answer.borrow_mut() = Some(tx);
        cx.spawn(async move |_| rx.await.unwrap_or_default())
    }
    fn confirm(
        &self,
        item: &super::PaletteItem,
        _: &super::PaletteScope,
        _: &mut Window,
        _: &mut App,
    ) {
        self.ran.borrow_mut().push(item.title.to_string());
    }
}

#[test]
fn enter_during_a_search_runs_the_new_top_row_not_the_old_one() {
    let mut ui = open_ui();
    let answer = Rc::new(RefCell::new(None));
    let ran = Rc::new(RefCell::new(Vec::new()));
    let (a, r) = (answer.clone(), ran.clone());
    ui.cx.update(|cx| {
        super::palette::register_provider(cx, Rc::new(SlowMode { answer: a, ran: r }));
    });
    ui.press(OPEN_SEARCH_KEY);
    ui.type_text("#a");
    // The answer for "#a" arrives.
    let tx = answer.borrow_mut().take().expect("a search ran");
    tx.send(vec![super::PaletteItem::new("old", "Old top row")])
        .unwrap();
    ui.settle();
    // More typing: the list still shows the old rows while the search runs.
    ui.type_text("b");
    assert!(ran.borrow().is_empty());
    ui.press("enter");
    assert!(ran.borrow().is_empty(), "waits for the right rows");
    assert!(ui.palette_open());
    let tx = answer.borrow_mut().take().expect("a search ran");
    tx.send(vec![super::PaletteItem::new("new", "New top row")])
        .unwrap();
    ui.settle();
    assert_eq!(*ran.borrow(), vec!["New top row".to_owned()]);
    assert!(!ui.palette_open());
}

#[test]
fn typing_in_the_palette_fires_no_shortcut() {
    let mut ui = open_ui();
    // Outside a text field the plain key runs its command.
    ui.press("g");
    assert_eq!(*ui.counts.plain.borrow(), 1);
    ui.press(OPEN_COMMANDS_KEY);
    ui.type_text("g g p l a i n");
    assert_eq!(*ui.counts.plain.borrow(), 1);
    let text = ui
        .cx
        .read(|cx| ui.shell.read(cx).palette().unwrap().read(cx).text(cx));
    assert_eq!(text, ">ggplain");
    assert!(ui.cx.read(coqo_ui::keys::unguarded_bindings).is_empty());
}

#[test]
fn user_keybindings_override_defaults_and_report_problems() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(super::keyfile::FILE_NAME);
    std::fs::write(
        &path,
        r#"
"test.say" = "mod+alt+y"
"test.plain" = []
"test.probe" = "ctrl+alt+p"
"nobody.nothing" = "mod+u"
"test.bad" = "hyper+q"
"agents.show" = "mod+shift+n"
"#,
    )
    .unwrap();
    let mut ui = open_ui();
    ui.cx.update(|cx| {
        super::use_files(
            CommandFiles {
                keybindings: Some(path.clone()),
                recent: None,
            },
            cx,
        )
    });
    ui.settle();
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    // The default is gone, the user's key runs it.
    ui.press("ctrl-alt-s");
    assert_eq!(*ui.counts.say.borrow(), 0);
    ui.press(&format!("{modifier}-alt-y"));
    assert_eq!(*ui.counts.say.borrow(), 1);
    // Unbound.
    ui.press("g");
    assert_eq!(*ui.counts.plain.borrow(), 0);
    // The palette shows the user's key.
    ui.press(OPEN_COMMANDS_KEY);
    let keys = ui.item("test.say").unwrap().keys.unwrap();
    assert!(keys.contains('Y'), "{keys}");
    ui.press("escape");

    let problems = ui
        .cx
        .read(|cx| cx.global::<CommandRegistry>().last_problems().to_vec());
    let has = |needle: &str| problems.iter().any(|p| p.contains(needle));
    assert!(has("`nobody.nothing`: no command"), "{problems:?}");
    assert!(has("`test.bad`: "), "{problems:?}");
    assert!(has("`chat.new` and `agents.show`"), "{problems:?}");

    // Reloading reads the file again.
    std::fs::write(&path, "\"test.say\" = \"mod+alt+z\"\n").unwrap();
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::ReloadKeybindings), cx));
    ui.settle();
    ui.press(&format!("{modifier}-alt-z"));
    assert_eq!(*ui.counts.say.borrow(), 2);
    ui.press("g");
    assert_eq!(*ui.counts.plain.borrow(), 1);
    let problems = ui
        .cx
        .read(|cx| cx.global::<CommandRegistry>().last_problems().to_vec());
    assert!(problems.is_empty(), "{problems:?}");
}

/// Renders the palette offscreen to PNGs for docs/design/palette.md. Needs
/// a GPU: `cargo test -p coqo -- --ignored palette_screenshots`. Writes to
/// `$COQO_SHOT_DIR` (default: the system temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn palette_screenshots() {
    use coqo_ui::{gpui::size, test::render_offscreen};

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (query, suffix) in [("", ""), ("key", "-query")] {
        for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
            let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
                crate::workspace::init(None, cx);
                crate::shell::init(cx);
                let registry = super::registry::registry(cx);
                for id in ["chat.new", "dock.split_right"] {
                    registry.touch(&id.into());
                }
                cx.new(|cx| {
                    let shell = Shell::new(
                        Rc::new(MemoryLayoutStore::default()),
                        DEFAULT_WORKSPACE,
                        window,
                        cx,
                    );
                    // After the first frame, so the focus path is known.
                    cx.spawn_in(window, async move |this, cx| {
                        this.update_in(cx, |shell, window, cx| {
                            shell.toggle_palette(query, window, cx)
                        })
                        .ok();
                    })
                    .detach();
                    shell
                })
            })
            .expect("offscreen render");
            let path = dir.join(format!("coqo-palette{suffix}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}

/// A palette with more rows than fit keeps every row at its token height
/// instead of squashing them to their text's height (#1211).
#[test]
fn an_overflowing_palette_keeps_its_row_heights() {
    let mut ui = open_ui();
    ui.cx.update(|cx| {
        let many: Vec<Command> = (0..40)
            .map(|i| Command::new(format!("test.many{i}"), format!("Many {i}"), "Test", Say))
            .collect();
        register(cx, many);
    });
    ui.press(OPEN_COMMANDS_KEY);
    let height = ui
        .cx
        .read(|cx| coqo_ui::ActiveTokens::tokens(cx).metrics.row_height);
    let rows = ui.frame(|window, _| {
        (0..40usize)
            .filter_map(|i| window.try_find(("palette-item", i)).map(|e| e.bounds()))
            .collect::<Vec<_>>()
    });
    assert!(
        rows.len() >= 10,
        "the palette draws its rows: {}",
        rows.len()
    );
    for pair in rows.windows(2) {
        assert_eq!(pair[0].size.height, height, "{:?}", pair[0]);
        assert!(
            pair[1].origin.y >= pair[0].origin.y + height,
            "rows don't overlap: {pair:?}"
        );
    }
}
