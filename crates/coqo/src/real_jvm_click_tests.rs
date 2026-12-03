// SPDX-License-Identifier: Apache-2.0

//! Java and Kotlin navigation the way the user meets it: a real `coqod`,
//! the bolt's own switch, a real server, and a real Ctrl/Cmd+click with the
//! mouse on a real project. Each click prints what the user would see: the
//! tab and line it landed on, a notice, a picker, or nothing at all.
//!
//! Opt-in, like `real_jdtls_tests`:
//!
//! ```sh
//! COQO_REAL_SERVERS=1 \
//! COQO_CLICK_DATA=<a folder that keeps installed servers between runs> \
//! COQO_CLICK_PROJECT=<a Java or Kotlin project> \
//! COQO_CLICK_LANG=java|kotlin \
//! COQO_CLICK_FILE=<a file in it, relative> \
//! COQO_CLICK_AT='<text to click>@<chars into it>;…' \
//!   cargo test -p coqo --bin coqo -- --ignored jvm_click_in_the_ui --nocapture
//! ```
//!
//! Each click rests the pointer first, then presses the modifier and
//! clicks without moving (#785); `COQO_CLICK_MOVING=1` moves with the
//! modifier held instead. A `CLICK … NOTHING` line is the bug #785 fixed:
//! the click changed nothing the user can see.

#![allow(clippy::single_range_in_vec_init)] // selections are lists of ranges

use std::{
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    intellisense::{self as ism, LanguageState},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    editor::CodeEditor,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Entity, Modifiers, Point, VisualTestContext,
        Window, WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use crate::{
    codenav::{Navigator, readonly::ReadOnlyDoc},
    daemon::{self, DaemonConfig},
    files::editor::FileEditor,
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::TestDaemon,
    workspace::{self, Workspaces},
};

const LOAD: Duration = Duration::from_secs(900);
const ANSWER: Duration = Duration::from_secs(30);

struct Ui {
    _tmp: tempfile::TempDir,
    _daemon: TestDaemon,
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    lang: String,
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

    fn pump(&mut self) {
        self.cx.run_until_parked();
        self.frame(|_, _| ());
    }

    fn wait_for(&mut self, what: &str, within: Duration, done: impl Fn(&mut Self) -> bool) -> bool {
        let t0 = Instant::now();
        loop {
            self.pump();
            if done(self) {
                eprintln!("[{:6.1}s] {what}", t0.elapsed().as_secs_f64());
                return true;
            }
            if t0.elapsed() >= within {
                eprintln!("[{:6.1}s] TIMED OUT: {what}", t0.elapsed().as_secs_f64());
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn workspace(&mut self) -> Option<(WorkspaceId, RootId)> {
        self.cx.read(|cx| {
            let w = Workspaces::global(cx)?;
            let current = w.read(cx).current()?;
            Some((current.id.clone(), current.roots[0].id))
        })
    }

    fn row(&mut self) -> Option<ism::LanguageInfo> {
        let (ws, _) = self.workspace()?;
        let lang = self.lang.clone();
        self.cx.read(|cx| {
            crate::intellisense::Bolt::global(cx)?
                .read(cx)
                .list(&ws)?
                .languages
                .iter()
                .find(|l| l.id == lang)
                .cloned()
        })
    }

    fn open(&mut self, path: &str) -> Entity<FileEditor> {
        let (workspace, root) = self.workspace().unwrap();
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        let tab = self
            .frame(|window, cx| {
                crate::questions::navigate::open_file(&dock, &workspace, root, path, window, cx)
            })
            .expect("a file tab");
        assert!(self.wait_for(&format!("{path} open"), ANSWER, |ui| {
            ui.cx.read(|cx| tab.read(cx).editor().is_some())
        }));
        tab
    }

    fn editor(&mut self, tab: &Entity<FileEditor>) -> Entity<CodeEditor> {
        self.cx.read(|cx| tab.read(cx).editor().cloned()).unwrap()
    }

    /// What the user sees: the active tab and its cursor, and the
    /// navigator's overlay.
    fn screen(&mut self) -> String {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.frame(|w, cx| {
            let dock = dock.read(cx);
            let tab = dock.active_tab().and_then(|id| dock.tab(id));
            let place = match tab {
                Some(t) => {
                    if let Some(f) = t.downcast::<FileEditor>() {
                        let f = f.read(cx);
                        let cursor = f.editor().map(|e| {
                            let e = e.read(cx);
                            let text = e.text(cx);
                            let at = e.selections(cx).first().map_or(0, |r| r.start);
                            let line = text[..at.min(text.len())].matches('\n').count() + 1;
                            let line_text = text.lines().nth(line - 1).unwrap_or("").trim();
                            format!("line {line}: {line_text:?}")
                        });
                        format!("file {} {}", f.path(), cursor.unwrap_or_default())
                    } else if let Some(r) = t.downcast::<ReadOnlyDoc>() {
                        format!("read-only {}", r.read(cx).origin_label())
                    } else {
                        "another tab".into()
                    }
                }
                None => "no tab".into(),
            };
            let nav = Navigator::for_window(w, cx).map(|n| {
                let n = n.read(cx);
                format!(
                    "busy={} notice={:?} picker={} peek={} source={:?}",
                    n.is_busy(),
                    n.notice().map(|n| n.text.to_string()),
                    n.picker().is_some(),
                    n.peek_card().is_some(),
                    n.last_source().map(|(_, s)| format!("{s:?}")),
                )
            });
            format!("{place} | {}", nav.unwrap_or_else(|| "no navigator".into()))
        })
    }
}

fn open_ui(project: PathBuf, data: PathBuf, lang: &str) -> Ui {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let daemon = TestDaemon::start(tmp.path().join("run"), data);
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let paths = daemon.paths.clone();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(paths);
        config.spawn = false;
        daemon::init(config, cx);
        workspace::init(Some(project), cx);
        crate::settings::init(cx);
        crate::shell::init(cx);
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
    let mut ui = Ui {
        _tmp: tmp,
        _daemon: daemon,
        cx,
        window,
        shell,
        lang: lang.to_owned(),
    };
    assert!(ui.wait_for("the workspace", ANSWER, |ui| ui.workspace().is_some()));
    ui
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

#[test]
#[ignore = "a real Java or Kotlin server; COQO_REAL_SERVERS=1 (see the module docs)"]
fn jvm_click_in_the_ui() {
    if env("COQO_REAL_SERVERS").is_none() {
        eprintln!("skipped: set COQO_REAL_SERVERS=1");
        return;
    }
    let project = PathBuf::from(env("COQO_CLICK_PROJECT").expect("COQO_CLICK_PROJECT"));
    let data = PathBuf::from(env("COQO_CLICK_DATA").expect("COQO_CLICK_DATA"));
    let lang = env("COQO_CLICK_LANG").unwrap_or_else(|| "java".into());
    let file = env("COQO_CLICK_FILE").expect("COQO_CLICK_FILE");
    let clicks = env("COQO_CLICK_AT").expect("COQO_CLICK_AT");
    let mut ui = open_ui(project, data, &lang);

    // The bolt's own switch, as the popover's toggle calls it.
    ui.wait_for("the bolt's row", ANSWER, |ui| ui.row().is_some());
    eprintln!("ROW before: {:?}", ui.row());
    let (workspace, _) = ui.workspace().unwrap();
    let bolt = ui
        .cx
        .read(|cx| crate::intellisense::Bolt::global(cx).unwrap());
    let l = lang.clone();
    ui.cx
        .update(|cx| bolt.update(cx, |b, cx| b.set(&workspace, &l, true, cx)));
    let t0 = Instant::now();
    let mut last = None;
    loop {
        ui.pump();
        let row = ui.row();
        let now = row
            .as_ref()
            .map(|r| (r.server.clone(), r.state, r.message.clone()));
        if now != last {
            eprintln!("[{:6.1}s] ROW {now:?}", t0.elapsed().as_secs_f64());
            last = now;
        }
        if row
            .as_ref()
            .is_some_and(|r| matches!(r.state, LanguageState::Ready | LanguageState::Failed))
        {
            break;
        }
        assert!(t0.elapsed() < LOAD, "never Ready: {row:?}");
        std::thread::sleep(Duration::from_millis(100));
    }

    let tab = ui.open(&file);
    let editor = ui.editor(&tab);
    let text = ui.cx.read(|cx| editor.read(cx).text(cx));
    let mut silent = Vec::new();
    for spec in clicks.split(';').filter(|s| !s.is_empty()) {
        let (needle, plus) = spec.rsplit_once('@').unwrap_or((spec, "1"));
        let plus: usize = plus.parse().unwrap();
        let Some(found) = text.find(needle) else {
            eprintln!("CLICK {needle:?}: not in the file");
            continue;
        };
        let offset = found + plus;
        // Back to the file, with the target on screen.
        let tab = ui.open(&file);
        let editor = ui.editor(&tab);
        ui.frame(|window, cx| {
            editor.update(cx, |e, cx| {
                e.focus(window, cx);
                e.set_selections(&[0..0], cx);
                e.reveal(offset..offset + 1, window, cx);
            })
        });
        let mut point = None;
        for _ in 0..50 {
            ui.pump();
            point = ui
                .cx
                .read(|cx| editor.read(cx).bounds_of(offset..offset + 1, cx))
                .map(|b| b.center());
            if point.is_some() {
                break;
            }
        }
        let Some(point) = point else {
            eprintln!("CLICK {needle:?}: never on screen");
            continue;
        };
        let before = ui.screen();
        let secondary = ui.cx.update(|cx| Modifiers::secondary_key(cx));
        let mut vcx = VisualTestContext::from_window(ui.window, &ui.cx);
        // A hand's way (#785): the pointer rests on the word, then the
        // modifier goes down and it clicks without moving. COQO_CLICK_MOVING
        // moves the pointer with the modifier held instead.
        let still = env("COQO_CLICK_MOVING").is_none();
        vcx.simulate_mouse_move(
            point,
            None,
            if still { Modifiers::none() } else { secondary },
        );
        ui.pump();
        if still {
            vcx.simulate_modifiers_change(secondary);
            ui.pump();
        }
        vcx.simulate_click(point, secondary);
        let t = Instant::now();
        let mut seen = vec![];
        while t.elapsed() < ANSWER {
            ui.pump();
            let s = ui.screen();
            if seen.last() != Some(&s) {
                eprintln!("  [{:5.2}s] {s}", t.elapsed().as_secs_f64());
                seen.push(s.clone());
            }
            // Settled: no longer busy and something showed, or 5 s of the
            // same.
            if !s.contains("busy=true") && s != before && t.elapsed() > Duration::from_secs(3) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let after = ui.screen();
        let verdict = if after == before {
            "NOTHING"
        } else if after.contains("notice=Some") {
            "NOTICE"
        } else if !after.starts_with(&format!("file {file} ")) {
            "MOVED (another tab)"
        } else if after.split(" | ").next() != before.split(" | ").next() {
            "MOVED (same file)"
        } else {
            "CHANGED, NOT MOVED"
        };
        println!("CLICK {needle:?}+{plus}: {verdict}\n  before: {before}\n  after:  {after}");
        if verdict == "NOTHING" || verdict == "CHANGED, NOT MOVED" {
            silent.push(needle.to_owned());
        }
    }
    assert!(silent.is_empty(), "clicks that showed nothing: {silent:?}");
}
