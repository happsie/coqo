// SPDX-License-Identifier: Apache-2.0

//! Java, Kotlin and TypeScript navigation the way the user meets it: a
//! real `coqod`, the bolt's own switch, a real server, and a real
//! Ctrl/Cmd+click with the mouse on a real project. Each click prints what
//! the user would see: the tab and line it landed on, a notice, a picker,
//! or nothing at all.
//!
//! Opt-in, like `real_jdtls_tests`:
//!
//! ```sh
//! COQO_REAL_SERVERS=1 \
//! COQO_CLICK_DATA=<a folder that keeps installed servers between runs> \
//! COQO_CLICK_PROJECT=<a Java, Kotlin or TypeScript project> \
//! COQO_CLICK_LANG=java|kotlin|typescript|rust|go|python \
//! COQO_CLICK_FILE=<a file in it, relative> \
//! COQO_CLICK_AT='<text to click>@<chars into it>;…' \
//!   cargo test -p coqo --bin coqo -- --ignored jvm_click_in_the_ui --nocapture
//! ```
//!
//! Each click rests the pointer first, then presses the modifier and
//! clicks without moving (#785); `COQO_CLICK_MOVING=1` moves with the
//! modifier held instead. A `CLICK … NOTHING` line is the bug #785 fixed:
//! the click changed nothing the user can see. `COQO_CLICK_SETTLE=1` waits
//! for the server to load the file's project before clicking, and
//! A click written `>text@n` clicks in the read-only tab the previous
//! click opened (a library's sources, #949). `COQO_CLICK_IDLE=<seconds>`
//! prints the bolt's row that long first (a
//! server that keeps crashing, #825). `COQO_CLICK_EARLY=1` clicks as soon
//! as the server is loading the project, the way a user doesn't wait for
//! Ready (ADR 0056). The test's timers don't run, so a click the server
//! leaves unanswered while loading shows nothing here, not the index's
//! answer it gets after 3 s in the app.
//!
//! `jvm_matrix_in_the_ui` turns several languages on (`java,kotlin`) and
//! checks each click of a specs file against where it must land: the JVM
//! click matrix, `fixtures/jvm-matrix/` (#970).
//!
//! `ts_click_in_the_ui` needs no project: it writes a small TypeScript
//! monorepo and checks that each kind of import lands on its definition
//! (`COQO_REAL_SERVERS=1`, and `COQO_CLICK_DATA` to keep vtsls).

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
    editor::{CodeEditor, Severity},
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Entity, Modifiers, Point, VisualTestContext,
        Window, WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use coqo_protocol::methods::lsp::Target;

use crate::{
    codenav::{NavKind, Navigator, readonly::ReadOnlyDoc, results::ResultsTab},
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
        let lang = self.lang.clone();
        self.row_of(&lang)
    }

    fn row_of(&mut self, lang: &str) -> Option<ism::LanguageInfo> {
        let (ws, _) = self.workspace()?;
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

    /// Wait for the bolt's row to be Ready (or Failed), printing each
    /// change.
    fn until_settled(&mut self, what: &str) {
        let lang = self.lang.clone();
        self.until_settled_of(&lang, what);
    }

    fn until_settled_of(&mut self, lang: &str, what: &str) {
        let t0 = Instant::now();
        let mut last = None;
        loop {
            self.pump();
            let row = self.row_of(lang);
            let now = row
                .as_ref()
                .map(|r| (r.server.clone(), r.state, r.message.clone()));
            if now != last {
                eprintln!(
                    "[{:6.1}s] ROW {lang} ({what}) {now:?}",
                    t0.elapsed().as_secs_f64()
                );
                last = now;
            }
            // COQO_CLICK_EARLY: the user doesn't wait for Ready; the
            // server has started and is loading the project.
            let early = env("COQO_CLICK_EARLY").is_some();
            if row.as_ref().is_some_and(|r| {
                matches!(r.state, LanguageState::Ready | LanguageState::Failed)
                    || (early && r.state == LanguageState::Indexing)
            }) {
                return;
            }
            assert!(t0.elapsed() < LOAD, "never Ready: {row:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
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
                        // No editor yet: the tab is still loading the file.
                        format!(
                            "file {} {}",
                            f.path(),
                            cursor.unwrap_or_else(|| "loading".into())
                        )
                    } else if let Some(r) = t.downcast::<ReadOnlyDoc>() {
                        let r = r.read(cx);
                        let e = r.editor().read(cx);
                        let text = e.text(cx);
                        let at = e.selections(cx).first().map_or(0, |r| r.start);
                        let line = text[..at.min(text.len())].matches('\n').count() + 1;
                        let line_text = text.lines().nth(line - 1).unwrap_or("").trim();
                        format!("read-only {} line {line}: {line_text:?}", r.origin_label())
                    } else if let Some(r) = t.downcast::<ResultsTab>() {
                        let groups: Vec<String> = r
                            .read(cx)
                            .groups()
                            .iter()
                            .map(|g| format!("{}x{}", g.name, g.items.len()))
                            .collect();
                        format!("results {}", groups.join(","))
                    } else {
                        "another tab".into()
                    }
                }
                None => "no tab".into(),
            };
            let nav = Navigator::for_window(w, cx).map(|n| {
                let n = n.read(cx);
                let picker = n.picker().map(|p| {
                    let p = p.read(cx);
                    let all: Vec<String> = p
                        .locations()
                        .iter()
                        .map(|l| {
                            let name = match &l.target {
                                Target::Workspace { path, .. } | Target::External { path } => {
                                    path.rsplit('/').next().unwrap_or(path).to_owned()
                                }
                                Target::Virtual { .. } => l.uri.clone(),
                            };
                            format!("{name}:{}", l.range.start.line + 1)
                        })
                        .collect();
                    format!("{} [{}]", p.locations().len(), all.join(","))
                });
                format!(
                    "busy={} notice={:?} picker={:?} peek={} source={:?}",
                    // A request still in flight counts as busy, so `settle`
                    // waits for a slow answer (#1103).
                    n.is_busy() || n.is_asking(),
                    n.notice().map(|n| n.text.to_string()),
                    picker,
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

/// Turn `ui`'s language on with the bolt's own switch, as the popover's
/// toggle calls it, and wait for its row to settle.
fn turn_on(ui: &mut Ui) {
    ui.wait_for("the bolt's row", ANSWER, |ui| ui.row().is_some());
    eprintln!("ROW before: {:?}", ui.row());
    let (workspace, _) = ui.workspace().unwrap();
    let bolt = ui
        .cx
        .read(|cx| crate::intellisense::Bolt::global(cx).unwrap());
    let l = ui.lang.clone();
    ui.cx
        .update(|cx| bolt.update(cx, |b, cx| b.set(&workspace, &l, true, cx)));
    ui.until_settled("on");
}

/// Turn every language of `langs` on, one switch after another as a user
/// does, and wait for each row to settle.
fn turn_all_on(ui: &mut Ui, langs: &[String]) {
    ui.wait_for("the bolt's rows", ANSWER, |ui| {
        langs.iter().all(|l| ui.row_of(l).is_some())
    });
    let (workspace, _) = ui.workspace().unwrap();
    let bolt = ui
        .cx
        .read(|cx| crate::intellisense::Bolt::global(cx).unwrap());
    for l in langs {
        eprintln!("ROW {l} before: {:?}", ui.row_of(l));
        ui.cx
            .update(|cx| bolt.update(cx, |b, cx| b.set(&workspace, l, true, cx)));
    }
    for l in langs {
        ui.until_settled_of(l, "on");
    }
}

/// Ctrl/Cmd+click `plus` chars into the first `needle` of `file`, the way a
/// hand does, and say what the user saw: the verdict and the screen after
/// (`None` when the text isn't there or never shows).
fn click(ui: &mut Ui, file: &str, needle: &str, plus: usize) -> Option<(&'static str, String)> {
    act(ui, file, needle, plus, None)
}

/// [`click`], or with `kind`, the cursor put there and `kind` asked for
/// the way its menu item or shortcut does.
fn act(
    ui: &mut Ui,
    file: &str,
    needle: &str,
    plus: usize,
    kind: Option<NavKind>,
) -> Option<(&'static str, String)> {
    let mut tab = None;
    // `>`: in the read-only tab the last click opened (#949). Otherwise back
    // to the file, with the target on screen.
    let editor = if file == ">" {
        let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
        let Some(doc) = ui.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tab(dock.active_tab()?)?.downcast::<ReadOnlyDoc>()
        }) else {
            eprintln!("CLICK {needle:?}: no read-only tab is active");
            return None;
        };
        ui.cx.read(|cx| doc.read(cx).editor().clone())
    } else {
        let t = ui.open(file);
        tab = Some(t.clone());
        ui.editor(&t)
    };
    let text = ui.cx.read(|cx| editor.read(cx).text(cx));
    let Some(found) = text.find(needle) else {
        eprintln!("CLICK {needle:?}: not in the file");
        return None;
    };
    let offset = found + plus;
    // The last click's notice or picker away.
    ui.frame(|window, cx| {
        if let Some(nav) = Navigator::for_window(window, cx) {
            nav.update(cx, |nav, cx| nav.dismiss(window, cx));
        }
    });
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
        return None;
    };
    let before = ui.screen();
    if let Some(kind) = kind {
        let tab = tab.expect("a file tab for an action");
        ui.frame(|window, cx| {
            editor.update(cx, |e, cx| e.set_selections(&[offset..offset], cx));
            tab.update(cx, |t, cx| t.navigate(kind, window, cx));
        });
        return settle(ui, file, needle, plus, before);
    }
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
    settle(ui, file, needle, plus, before)
}

/// Wait for what a click or action shows, and say what it was.
fn settle(
    ui: &mut Ui,
    file: &str,
    needle: &str,
    plus: usize,
    before: String,
) -> Option<(&'static str, String)> {
    let t = Instant::now();
    let mut seen = vec![];
    // When the screen last changed: a settled screen has held still a while.
    let mut changed = Instant::now();
    while t.elapsed() < ANSWER {
        ui.pump();
        let s = ui.screen();
        if seen.last() != Some(&s) {
            eprintln!("  [{:5.2}s] {s}", t.elapsed().as_secs_f64());
            seen.push(s.clone());
            changed = Instant::now();
        }
        // Settled: no longer busy, no tab still loading, and something
        // showed, 3 s after the click and held still for 500 ms (#1103).
        if !s.contains("busy=true")
            && !s.contains(" loading |")
            && s != before
            && t.elapsed() > Duration::from_secs(3)
            && changed.elapsed() > Duration::from_millis(500)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let after = ui.screen();
    let verdict = if after == before {
        "NOTHING"
    } else if after.contains("notice=Some") {
        "NOTICE"
    } else if after.contains("picker=Some") {
        "PICKER"
    } else if after.starts_with("results ") {
        "RESULTS"
    } else if file == ">" {
        "MOVED"
    } else if !after.starts_with(&format!("file {file} ")) {
        "MOVED (another tab)"
    } else if after.split(" | ").next() != before.split(" | ").next() {
        "MOVED (same file)"
    } else {
        "CHANGED, NOT MOVED"
    };
    println!("CLICK {needle:?}+{plus}: {verdict}\n  before: {before}\n  after:  {after}");
    Some((verdict, after))
}

#[test]
#[ignore = "a real language server; COQO_REAL_SERVERS=1 (see the module docs)"]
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
    turn_on(&mut ui);

    let _tab = ui.open(&file);
    // COQO_CLICK_SETTLE: wait for the server to load the file's project too.
    if env("COQO_CLICK_SETTLE").is_some() {
        ui.pump();
        std::thread::sleep(Duration::from_secs(2));
        ui.until_settled("file open");
    }
    // COQO_CLICK_IDLE=<seconds>: watch the row that long before clicking
    // (a server that keeps crashing, #825).
    if let Some(idle) = env("COQO_CLICK_IDLE").and_then(|s| s.parse::<u64>().ok()) {
        let t0 = Instant::now();
        let mut last = None;
        while t0.elapsed() < Duration::from_secs(idle) {
            ui.pump();
            let now = ui.row().map(|r| (r.state, r.message));
            if now != last {
                eprintln!("[{:6.1}s] ROW (idle) {now:?}", t0.elapsed().as_secs_f64());
                last = now;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let mut silent = Vec::new();
    for spec in clicks.split(';').filter(|s| !s.is_empty()) {
        let (needle, plus) = spec.rsplit_once('@').unwrap_or((spec, "1"));
        let plus: usize = plus.parse().unwrap();
        // `>text`: click in the read-only tab the last click opened.
        let (in_file, needle) = match needle.strip_prefix('>') {
            Some(rest) => (">", rest),
            None => (file.as_str(), needle),
        };
        if let Some((verdict, _)) = click(&mut ui, in_file, needle, plus)
            && matches!(verdict, "NOTHING" | "CHANGED, NOT MOVED")
        {
            silent.push(needle.to_owned());
        }
    }
    assert!(silent.is_empty(), "clicks that showed nothing: {silent:?}");
}

/// Several languages on one project, every click checked against where it
/// must land. `COQO_CLICK_LANG` lists the languages (`java,kotlin`), and
/// `COQO_CLICK_SPECS` names a file of clicks, one a line:
///
/// ```text
/// click | app/src/main/java/com/acme/shop/Cart.java | Money.of@1 | Money.java line 4
/// impl  | core/src/main/java/com/acme/shop/PriceRule.java | apply@1 | HalfOff
/// refs  | core/src/main/kotlin/com/acme/shop/Item.kt | price@1 | Cart.ktx;Checkout.javax
/// click | > | ArrayList@1 | read-only
/// ```
///
/// `click` is a Ctrl/Cmd+click; `def`, `decl`, `type`, `impl` and `refs`
/// ask for that kind at the spot. The last column lists, `;` between them,
/// texts the screen must show afterwards (empty: anything but nothing).
/// `clean | <file>` (no more columns) opens the file and checks that it
/// shows no errors for [`CLEAN_FOR`] on end within [`CLEAN_WITHIN`]: no
/// false "cannot be resolved" on Java that uses Kotlin (#1003).
/// `#` starts a comment. Prints a `PASS`/`FAIL` table at the end.
#[test]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see the module docs)"]
fn jvm_matrix_in_the_ui() {
    if env("COQO_REAL_SERVERS").is_none() {
        eprintln!("skipped: set COQO_REAL_SERVERS=1");
        return;
    }
    let project = PathBuf::from(env("COQO_CLICK_PROJECT").expect("COQO_CLICK_PROJECT"));
    let data = PathBuf::from(env("COQO_CLICK_DATA").expect("COQO_CLICK_DATA"));
    let langs: Vec<String> = env("COQO_CLICK_LANG")
        .unwrap_or_else(|| "java".into())
        .split(',')
        .map(|l| l.trim().to_owned())
        .collect();
    let specs = std::fs::read_to_string(env("COQO_CLICK_SPECS").expect("COQO_CLICK_SPECS"))
        .expect("the specs file");
    let mut ui = open_ui(project, data, &langs[0]);
    let t0 = Instant::now();
    turn_all_on(&mut ui, &langs);
    eprintln!("ON in {:.1}s", t0.elapsed().as_secs_f64());
    let mut table = Vec::new();
    for line in specs.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split(" | ").map(str::trim).collect();
        if let ["clean", file] = cols[..] {
            let t = Instant::now();
            let errors = errors_in(&mut ui, file);
            let ok = errors.is_empty();
            let verdict = if ok { "NO ERRORS" } else { "ERRORS" };
            table.push((
                ok,
                line.to_owned(),
                verdict,
                errors.join("; "),
                t.elapsed().as_secs_f64(),
            ));
            continue;
        }
        let [kind, file, at, expect] = cols[..] else {
            panic!("a spec is `kind | file | text@n | expect`: {line}");
        };
        let (needle, plus) = at.rsplit_once('@').unwrap_or((at, "1"));
        let plus: usize = plus.parse().expect("@n");
        let kind = match kind {
            "click" => None,
            "def" => Some(NavKind::Definition),
            "decl" => Some(NavKind::Declaration),
            "type" => Some(NavKind::TypeDefinition),
            "impl" => Some(NavKind::Implementation),
            "refs" => Some(NavKind::References),
            other => panic!("unknown kind {other}"),
        };
        let t = Instant::now();
        let got = act(&mut ui, file, needle, plus, kind);
        let took = t.elapsed().as_secs_f64();
        let (verdict, after) = got.unwrap_or(("NOT FOUND", String::new()));
        let wanted: Vec<&str> = expect
            .split(';')
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .collect();
        let ok = !matches!(verdict, "NOTHING" | "CHANGED, NOT MOVED" | "NOT FOUND")
            && wanted.iter().all(|w| after.contains(w));
        table.push((ok, line.to_owned(), verdict, after, took));
    }
    println!(
        "\n==== MATRIX {} ====",
        env("COQO_CLICK_PROJECT").unwrap_or_default()
    );
    for (ok, line, verdict, after, took) in &table {
        println!(
            "{} [{took:4.1}s] {line}\n       {verdict}: {after}",
            if *ok { "PASS" } else { "FAIL" }
        );
    }
    let failed = table.iter().filter(|t| !t.0).count();
    println!(
        "==== {} of {} passed ====",
        table.len() - failed,
        table.len()
    );
    assert_eq!(failed, 0, "clicks that missed");
}

/// How long a `clean` spec waits for a file's errors to go: the glue's
/// first Kotlin compile can still run.
const CLEAN_WITHIN: Duration = Duration::from_secs(120);

/// How long a file must show no errors for a `clean` spec to pass.
const CLEAN_FOR: Duration = Duration::from_secs(8);

/// The errors `file` (relative to the project) shows once none are left or
/// [`CLEAN_WITHIN`] passed: line and message.
fn errors_in(ui: &mut Ui, file: &str) -> Vec<String> {
    let tab = ui.open(file);
    let editor = ui.editor(&tab);
    let errors = |ui: &mut Ui| -> Vec<String> {
        ui.cx.read(|cx| {
            let e = editor.read(cx);
            let text = e.text(cx);
            e.diagnostics()
                .into_iter()
                .filter(|d| d.severity == Severity::Error)
                .map(|d| {
                    let line = text[..d.range.start.min(text.len())].lines().count().max(1);
                    format!("line {line}: {}", d.message)
                })
                .collect()
        })
    };
    // Without errors for [`CLEAN_FOR`] on end: not merely before JDT LS's
    // first diagnostics.
    let since = std::cell::Cell::new(Instant::now());
    ui.wait_for(&format!("{file} without errors"), CLEAN_WITHIN, |ui| {
        if !errors(ui).is_empty() {
            since.set(Instant::now());
        }
        since.get().elapsed() >= CLEAN_FOR
    });
    errors(ui)
}

/// A small TypeScript monorepo, written out, with what its clicks must
/// reach: a relative import, a `paths` alias, a workspace package (linked
/// into `node_modules` as npm does), a `.tsx` component, and a package's
/// typings in `node_modules`. No install: the links and typings are
/// written by hand.
fn ts_monorepo(root: &std::path::Path) {
    let write = |path: &str, text: &str| {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write(
        "package.json",
        r#"{ "name": "mono", "private": true, "workspaces": ["packages/*", "apps/*"] }"#,
    );
    write(
        "tsconfig.json",
        r#"{ "compilerOptions": { "target": "ES2022", "module": "ESNext",
  "moduleResolution": "Bundler", "strict": true, "jsx": "preserve", "baseUrl": ".",
  "paths": { "@app/*": ["apps/web/src/*"] } },
  "include": ["apps", "packages"] }"#,
    );
    write(
        "packages/util/package.json",
        r#"{ "name": "@mono/util", "version": "1.0.0", "types": "src/index.ts" }"#,
    );
    write(
        "packages/util/src/index.ts",
        "export function clamp(n: number, lo: number, hi: number): number {\n  \
         return Math.min(hi, Math.max(lo, n));\n}\n",
    );
    write(
        "node_modules/left-pad/package.json",
        r#"{ "name": "left-pad", "version": "1.3.0", "types": "index.d.ts" }"#,
    );
    write(
        "node_modules/left-pad/index.d.ts",
        "declare function leftPad(text: string, length: number): string;\n\
         export default leftPad;\n",
    );
    std::fs::create_dir_all(root.join("node_modules/@mono")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("../../packages/util", root.join("node_modules/@mono/util"))
        .unwrap();
    write(
        "apps/web/src/lib/math.ts",
        "export function double(n: number): number {\n  return n * 2;\n}\n",
    );
    write(
        "apps/web/src/lib/greet.ts",
        "export function greet(name: string): string {\n  return `hello ${name}`;\n}\n",
    );
    write(
        "apps/web/src/Badge.tsx",
        "export function Badge(props: { label: string }) {\n  return props.label;\n}\n",
    );
    write(
        "apps/web/src/main.tsx",
        "import leftPad from \"left-pad\";\n\
         import { clamp } from \"@mono/util\";\n\
         import { greet } from \"@app/lib/greet\";\n\
         import { double } from \"./lib/math\";\n\
         import { Badge } from \"./Badge\";\n\
         \n\
         export const out = leftPad(greet(\"x\"), clamp(double(2), 0, 9));\n\
         export const badge = <Badge label={out} />;\n",
    );
}

/// TypeScript's Ctrl/Cmd+click on real vtsls, the way a hand does (#825):
/// every kind of import lands on its definition. `COQO_CLICK_DATA` keeps
/// vtsls between runs (it is installed on the first).
#[test]
#[ignore = "real vtsls; COQO_REAL_SERVERS=1 (see the module docs)"]
fn ts_click_in_the_ui() {
    if env("COQO_REAL_SERVERS").is_none() {
        eprintln!("skipped: set COQO_REAL_SERVERS=1");
        return;
    }
    let project = tempfile::tempdir().unwrap();
    ts_monorepo(project.path());
    let scratch = tempfile::tempdir().unwrap();
    let data = env("COQO_CLICK_DATA").map_or_else(|| scratch.path().join("data"), PathBuf::from);
    let mut ui = open_ui(project.path().to_path_buf(), data, "typescript");
    turn_on(&mut ui);
    let file = "apps/web/src/main.tsx";
    let _tab = ui.open(file);
    ui.pump();
    std::thread::sleep(Duration::from_secs(1));
    ui.until_settled("file open");
    let row = ui.row().unwrap();
    assert_eq!(row.state, LanguageState::Ready, "{row:?}");
    let mut wrong = Vec::new();
    for (needle, plus, lands) in [
        (
            "leftPad(greet",
            2,
            "file node_modules/left-pad/index.d.ts line 1:",
        ),
        ("clamp(double", 2, "file packages/util/src/index.ts line 1:"),
        ("greet(\"x\")", 2, "file apps/web/src/lib/greet.ts line 1:"),
        ("double(2)", 2, "file apps/web/src/lib/math.ts line 1:"),
        ("<Badge", 2, "file apps/web/src/Badge.tsx line 1:"),
        ("{ greet }", 3, "file apps/web/src/lib/greet.ts line 1:"),
    ] {
        match click(&mut ui, file, needle, plus) {
            Some(("MOVED (another tab)", after)) if after.starts_with(lands) => {}
            other => wrong.push(format!("{needle}: {other:?}, wanted {lands}")),
        }
    }
    assert!(
        wrong.is_empty(),
        "clicks that did not land:\n{}",
        wrong.join("\n")
    );
}
