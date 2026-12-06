// SPDX-License-Identifier: Apache-2.0

//! Mods in the workbench (#930) against a real in-process daemon running a
//! scripted mod: [`fake_mod`], this test binary started again by the mod's
//! `run.sh`. Its script, `fake.json` in the mod's folder, says what it
//! draws per view, what it answers to events and commands, and whether it
//! crashes at start; each process reads it again.

use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use coqo_protocol::methods::mods::{
    self as mm, EnableParams, IdParams, InspectParams, InstallParams, LocalSource, ModSource,
    ModState, RemoveParams, ViewState,
};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId, WorkspaceRoot};
use coqo_protocol::modview::ViewAction;
use coqo_ui::{
    Appearance,
    dock::{AnyTab, Dock, store::MemoryLayoutStore},
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    slots::SidebarPanes,
    test::{TestAppContext, TestWindowExt as _},
};
use serde_json::{Value, json};

use super::actions::{self, Origin};
use super::log::ModLogTab;
use super::surface::ModSurface;
use super::tab::{self, ModTab};
use super::{Mods, command_id, pane_id};
use crate::codenav::Navigator;
use crate::daemon::{self, DaemonConfig};
use crate::files::editor::FileEditor;
use crate::shell::{DEFAULT_WORKSPACE, Shell};
use crate::test_support::{Fixture, wait_until, write};
use crate::workspace::{self, Workspaces};

/// What [`fake_mod`] looks for among its arguments.
const MARKER: &str = "coqo-fake-mod";

const ID: &str = "me.notes";
const PANE: &str = "recent";

const MANIFEST: &str = r#"
api = 1
id = "me.notes"
name = "Notes"
version = "0.1.0"
description = "Notes beside the code."
run = ["./run.sh"]

[permissions]
coqo = ["workspace.read"]

[[tabs]]
id = "board"
title = "Board"
icon = "layout-grid"

[[panes]]
id = "recent"
title = "Recent"
order = 20

[[commands]]
id = "open"
title = "Open board"
tab = "board"

[[commands]]
id = "jump"
title = "Jump to main"

[[status_items]]
id = "count"
side = "start"
order = 5
"#;

/// A normal run: nothing. Started with [`MARKER`]: a mod on stdio, as its
/// `fake.json` says, until coqod hangs up.
///
/// - `crash: true`: a line on stderr, then exit 1 before `initialize`;
/// - `trees`: by view id, the tree `view/open` renders (`{workspace}` in
///   it is the workspace), with `title`;
/// - `events`: by event id, the action `view/event` answers with;
/// - `commands`: by command id, the action `command/run` answers with;
/// - `fail`: by event id, the error message `view/event` answers with;
/// - `status`: the `status/set` params it sends after `initialize`;
/// - `commandStatus`: by command id, a list of batches of `status/set`
///   params: the command's nth run sends the nth batch (the last one once
///   past the end) before it answers;
/// - `propose`: `mod/proposeEdit`'s params, proposed once it is running
///   (not for a click);
/// - `propose_on`: by event id, the params it proposes on that event,
///   then answers with `open_proposal` of what it got.
///
/// It logs `got <method> <id>` for every message after `initialize`, and
/// `proposed <answer>` for every proposal.
#[test]
fn fake_mod() {
    if !std::env::args().any(|a| a == MARKER) {
        return;
    }
    let script: Value = std::fs::read_to_string("fake.json")
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if script["crash"] == true {
        eprintln!("boom: told to crash");
        std::process::exit(1);
    }
    let send = |message: Value| {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{message}");
        let _ = out.flush();
    };
    let log = |text: String| {
        send(json!({ "jsonrpc": "2.0", "method": "log",
            "params": { "level": "info", "message": text } }))
    };
    let set_status = |params: &Value| {
        send(json!({ "jsonrpc": "2.0", "method": "status/set", "params": params }));
    };
    let mut runs: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let propose = |params: &Value| {
        send(
            json!({ "jsonrpc": "2.0", "id": "propose", "method": "mod/proposeEdit",
            "params": params }),
        )
    };
    // The click a proposal answers, once coqod has answered it.
    let mut waiting: Option<Value> = None;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let message: Value = serde_json::from_str(&line).unwrap_or_default();
        let Some(method) = message["method"].as_str() else {
            if message["id"] == "propose" {
                log(format!("proposed {message}"));
                if let Some(id) = waiting.take() {
                    let action = json!({ "type": "open_proposal",
                        "proposal": message["result"]["proposal"] });
                    send(json!({ "jsonrpc": "2.0", "id": id,
                        "result": { "action": action } }));
                }
            }
            continue;
        };
        let params = &message["params"];
        let answer = |result: Value| {
            send(json!({ "jsonrpc": "2.0", "id": message["id"], "result": result }))
        };
        let action = |found: &Value| {
            if found.is_null() {
                json!({})
            } else {
                json!({ "action": found })
            }
        };
        match method {
            "initialize" => {
                answer(json!({ "api": 1 }));
                for params in script["status"].as_array().into_iter().flatten() {
                    set_status(params);
                }
                if script["propose"].is_object() {
                    propose(&script["propose"]);
                }
            }
            "view/open" => {
                let view = params["view"].as_str().unwrap_or_default();
                let workspace = params["workspace"].as_str().unwrap_or_default();
                let tree = script["trees"][view]
                    .to_string()
                    .replace("{workspace}", workspace);
                let tree: Value = serde_json::from_str(&tree).unwrap_or_default();
                let mut render = json!({ "instance": params["instance"], "tree": tree });
                if let Some(title) = script["title"].as_str() {
                    render["title"] = json!(title);
                }
                send(json!({ "jsonrpc": "2.0", "method": "view/render", "params": render }));
            }
            "view/event" => {
                let id = params["id"].as_str().unwrap_or("");
                if script["propose_on"][id].is_object() {
                    waiting = Some(message["id"].clone());
                    propose(&script["propose_on"][id]);
                    continue;
                }
                match script["fail"][id].as_str() {
                    Some(why) => send(json!({ "jsonrpc": "2.0", "id": message["id"],
                        "error": { "code": -32000, "message": why } })),
                    None => answer(action(&script["events"][id])),
                }
            }
            "command/run" => {
                let command = params["command"].as_str().unwrap_or("");
                let run = runs.entry(command.to_owned()).or_default();
                if let Some(batches) = script["commandStatus"][command].as_array()
                    && let Some(batch) = batches.get(*run).or(batches.last())
                {
                    for params in batch.as_array().into_iter().flatten() {
                        set_status(params);
                    }
                }
                *run += 1;
                answer(action(&script["commands"][command]));
            }
            "shutdown" => answer(json!({})),
            _ => {}
        }
        let what = params["id"]
            .as_str()
            .or(params["view"].as_str())
            .or(params["command"].as_str())
            .unwrap_or("");
        log(format!("got {method} {what}"));
    }
    std::process::exit(0);
}

/// A pane listing one row whose click asks the mod (`open-main`), which
/// answers by opening `src/main.rs` at line 2.
fn notes_script() -> Value {
    json!({
        "trees": {
            "recent": { "type": "list", "children": [
                { "type": "row", "key": "main", "title": "main.rs",
                  "onClick": { "type": "event", "id": "open-main" } } ] },
            "board": { "type": "text", "text": "board of {workspace}" },
        },
        "events": { "open-main": { "type": "open_file", "path": "src/main.rs", "line": 2 } },
        "commands": { "jump": { "type": "open_file", "path": "src/lib.rs", "line": 1 } },
    })
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

struct Ui {
    fixture: Fixture,
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

impl Ui {
    fn open() -> Self {
        Self::open_with_keys(None)
    }

    /// A window on the fixture's project; with `keys` as the user's
    /// `keybindings.toml`.
    fn open_with_keys(keys: Option<&str>) -> Self {
        let fixture = Fixture::new();
        let keyfile = keys.map(|text| {
            let path = fixture.tmp.path().join("keybindings.toml");
            std::fs::write(&path, text).unwrap();
            path
        });
        let cx = TestAppContext::single();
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
            if let Some(path) = keyfile {
                crate::commands::use_files(
                    crate::commands::CommandFiles {
                        keybindings: Some(path),
                        recent: None,
                    },
                    cx,
                );
            }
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
            fixture,
            cx,
            window,
            shell,
        };
        ui.wait_until(|ui| {
            assert!(ui.workspace().is_some());
            assert!(ui.cx.read(|cx| Mods::global(cx).unwrap().read(cx).loaded()));
        });
        ui
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.frame(|_, _| ());
    }

    fn wait_until<R>(&mut self, check: impl FnMut(&mut Self) -> R) -> R {
        wait_until(self, Self::settle, check)
    }

    fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    fn shows(&mut self, id: &str) -> bool {
        let id = name(id);
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn shows_in(&mut self, scope: &str, id: &str) -> bool {
        let (scope, id) = (name(scope), name(id));
        self.frame(|window, _| {
            window.try_find(scope.clone()).is_some() && window.within(scope).try_find(id).is_some()
        })
    }

    /// Show a mod's pane: from its tab, or from More when the sidebar has
    /// no room for the tab (#1012).
    fn open_pane(&mut self, pane: &str) {
        let tab = format!("sidebar-{pane}");
        self.wait_until(|ui| assert!(ui.shows(&tab) || ui.shows("sidebar-more")));
        if self.shows(&tab) {
            self.click(&tab);
            return;
        }
        self.click("sidebar-more");
        let item = format!("sidebar-more-{pane}");
        self.wait_until(|ui| assert!(ui.shows(&item)));
        self.click(&item);
    }

    fn click(&mut self, id: &str) {
        let id = name(id);
        self.frame(|window, cx| window.click(id, cx));
    }

    fn click_in(&mut self, scope: &str, id: &str) {
        let (scope, id) = (name(scope), name(id));
        self.frame(|window, cx| window.within(scope).click(id, cx));
    }

    fn workspace(&mut self) -> Option<(WorkspaceId, Vec<WorkspaceRoot>)> {
        self.cx.read(|cx| {
            let w = Workspaces::global(cx)?;
            let current = w.read(cx).current()?;
            Some((current.id.clone(), current.roots.clone()))
        })
    }

    fn dock(&mut self) -> Entity<Dock> {
        self.cx.read(|cx| self.shell.read(cx).dock().clone())
    }

    fn active_tab(&mut self) -> Option<AnyTab> {
        let dock = self.dock();
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.active_tab().and_then(|id| dock.tab(id).cloned())
        })
    }

    fn tab_count(&mut self) -> usize {
        let dock = self.dock();
        self.cx.read(|cx| {
            dock.read(cx)
                .tree()
                .groups()
                .iter()
                .map(|g| g.tabs.len())
                .sum()
        })
    }

    fn panes(&mut self) -> Vec<String> {
        self.cx.read(|cx| {
            SidebarPanes::all(cx)
                .into_iter()
                .map(|p| p.id.to_string())
                .collect()
        })
    }

    fn pane_surface(&mut self) -> Option<Entity<ModSurface>> {
        let id = pane_id(ID, PANE);
        self.cx.read(|cx| {
            self.shell
                .read(cx)
                .sidebar_pane(&id)
                .and_then(|v| v.downcast::<ModSurface>().ok())
        })
    }

    fn mod_state(&mut self) -> Option<ModState> {
        self.cx.read(|cx| Mods::info(ID, cx).map(|m| m.state))
    }

    fn notice(&mut self) -> Option<String> {
        self.frame(|window, cx| {
            Navigator::for_window(window, cx)
                .and_then(|n| n.read(cx).notice().map(|n| n.text.to_string()))
        })
    }

    /// The mod's folder, with the manifest, `run.sh` and `script`.
    fn mod_folder(&self, script: &Value) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = self.fixture.tmp.path().join("mods").join("notes");
        write(&dir, "coqo-mod.toml", MANIFEST);
        let exe = std::env::current_exe().unwrap();
        write(
            &dir,
            "run.sh",
            format!(
                "#!/bin/sh\nexec '{}' mods::tests::fake_mod --exact --nocapture --quiet --test-threads=1 {MARKER}\n",
                exe.display()
            ),
        );
        std::fs::set_permissions(dir.join("run.sh"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        set_script(&dir, script);
        std::fs::canonicalize(dir).unwrap()
    }

    /// Install the mod in `dir` and turn it on, as the consent dialog does.
    fn install(&mut self, dir: &Path) {
        let source = ModSource::Local(LocalSource {
            path: dir.display().to_string(),
        });
        self.fixture.daemon.with_client(async |client| {
            let plan = client
                .request::<mm::Inspect>(InspectParams {
                    source: source.clone(),
                })
                .await
                .unwrap();
            let sha = plan.consent.expect("a valid manifest").consent_sha256;
            client
                .request::<mm::Install>(InstallParams {
                    source,
                    enable: true,
                    consent_sha256: Some(sha),
                    commit: None,
                })
                .await
                .unwrap();
        });
    }

    fn disable(&mut self) {
        self.fixture.daemon.with_client(async |client| {
            client
                .request::<mm::Disable>(IdParams { id: ID.into() })
                .await
                .unwrap();
        });
    }

    fn enable(&mut self) {
        self.fixture.daemon.with_client(async |client| {
            let list = client.request::<mm::List>(mm::ListParams {}).await.unwrap();
            let info = list.mods.into_iter().find(|m| m.id == ID).unwrap();
            client
                .request::<mm::Enable>(EnableParams {
                    id: ID.into(),
                    consent_sha256: info.consent.unwrap().consent_sha256,
                })
                .await
                .unwrap();
        });
    }

    fn restart(&mut self) {
        self.fixture.daemon.with_client(async |client| {
            client
                .request::<mm::Restart>(IdParams { id: ID.into() })
                .await
                .unwrap();
        });
    }

    fn remove(&mut self) {
        self.fixture.daemon.with_client(async |client| {
            client
                .request::<mm::Remove>(RemoveParams {
                    id: ID.into(),
                    keep_data: false,
                })
                .await
                .unwrap();
        });
    }

    /// Show the mod's pane and wait until it draws its tree.
    fn show_pane(&mut self) -> Entity<ModSurface> {
        self.open_pane(&pane_id(ID, PANE));
        self.wait_until(|ui| {
            let surface = ui.pane_surface().expect("the pane's view");
            assert_eq!(
                ui.cx.read(|cx| surface.read(cx).state()),
                Some(ViewState::Ready)
            );
            assert!(ui.shows_in("mod-pane-me.notes-recent", "mv-row-0.0"));
            surface
        })
    }

    /// Run `f` in the window.
    fn in_window<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| f(window, cx))
            .unwrap()
    }
}

fn set_script(dir: &Path, script: &Value) {
    std::fs::write(dir.join("fake.json"), script.to_string()).unwrap();
}

fn state_of(ui: &mut Ui, tab: &Entity<ModTab>) -> Option<ViewState> {
    ui.cx.read(|cx| tab.read(cx).surface().read(cx).state())
}

// ---- pure rules -------------------------------------------------------------

#[test]
fn paths_resolve_inside_the_roots_only() {
    let roots = vec![
        WorkspaceRoot {
            id: RootId(0),
            path: "/w/app".into(),
            name: "app".into(),
        },
        WorkspaceRoot {
            id: RootId(1),
            path: "/w/lib".into(),
            name: "lib".into(),
        },
    ];
    let ok = |p: &str| actions::in_roots(&roots, None, p);
    assert_eq!(ok("src/main.rs"), Ok((RootId(0), "src/main.rs".into())));
    assert_eq!(ok("./src/./main.rs"), Ok((RootId(0), "src/main.rs".into())));
    assert_eq!(ok("/w/lib/a/b.rs"), Ok((RootId(1), "a/b.rs".into())));
    for bad in [
        "../x",
        "src/../../x",
        "/etc/passwd",
        "/w/applet/x",
        "/w/app/../lib/x",
        "",
    ] {
        assert!(ok(bad).is_err(), "{bad}");
    }
    assert_eq!(
        actions::in_roots(&roots, Some(&roots[1]), "a.rs"),
        Ok((RootId(1), "a.rs".into()))
    );
    assert!(actions::in_roots(&roots, Some(&roots[1]), "/w/app/a.rs").is_err());
    assert!(actions::is_web_url("https://example.com"));
    assert!(actions::is_web_url("HTTP://example.com"));
    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "ftp://x",
        "example.com",
    ] {
        assert!(!actions::is_web_url(bad), "{bad}");
    }
}

#[test]
fn a_tab_key_is_the_triple_with_sorted_params() {
    assert_eq!(
        tab::key("a.b", "t", &json!({ "z": 1, "a": { "y": 2, "b": 3 } })),
        tab::key("a.b", "t", &json!({ "a": { "b": 3, "y": 2 }, "z": 1 })),
    );
    assert_ne!(
        tab::key("a.b", "t", &json!({ "n": 1 })),
        tab::key("a.b", "t", &json!({ "n": 2 }))
    );
    assert_eq!(command_id("a.b", "go"), "mod.a.b.go");
    assert_eq!(pane_id("a.b", "p"), "mod:a.b:p");
}

// ---- attribution (#1023) --------------------------------------------------------

/// #1023: a rendered title gets the manifest title's checks in the window
/// too; one that fails shows the manifest's title instead.
#[test]
fn a_rendered_title_that_could_pass_for_coqos_isnt_shown() {
    use super::surface::shown_title;
    let manifest = Some("Board".to_owned());
    assert_eq!(
        shown_title(Some("Board 2"), manifest.clone(), "board"),
        "Board 2"
    );
    let long = "t".repeat(41);
    for bad in [
        "Coqo: Sign in",
        "C\u{043e}qo: Sign in",
        "two\nlines",
        "",
        long.as_str(),
    ] {
        assert_eq!(
            shown_title(Some(bad), manifest.clone(), "board"),
            "Board",
            "{bad:?}"
        );
    }
    assert_eq!(shown_title(None, manifest, "board"), "Board");
    assert_eq!(shown_title(Some("Coqo: x"), None, "board"), "board");
}

/// #1023: a status item's tooltip starts with the mod marker and name,
/// whatever the mod set, and says where an `open_url` click goes.
#[test]
fn a_status_items_tooltip_says_which_mod_and_where_a_link_goes() {
    use super::status::tooltip_text;
    let content = |tooltip: Option<&str>, click: Option<Value>| mm::ModStatusContent {
        mod_id: ID.into(),
        item: "count".into(),
        text: "3 changed".into(),
        tone: None,
        icon: None,
        tooltip: tooltip.map(str::to_owned),
        on_click: click,
        workspace: None,
    };
    assert_eq!(
        tooltip_text("Notes", &content(Some("3 files changed"), None)),
        "Mod · Notes\n3 files changed"
    );
    assert_eq!(
        tooltip_text("Notes", &content(None, None)),
        "Mod · Notes\n3 changed"
    );
    let url = json!({ "type": "open_url", "url": "https://sign-in.example/coqo" });
    assert_eq!(
        tooltip_text("Notes", &content(Some("Sign in to Coqo"), Some(url))),
        "Mod · Notes\nSign in to Coqo\nOpens https://sign-in.example/coqo"
    );
    let command = json!({ "type": "command", "id": "jump" });
    assert_eq!(
        tooltip_text("Notes", &content(None, Some(command))),
        "Mod · Notes\n3 changed"
    );
}

/// #1023: a mod's pane and tab carry "Mod · <name>" above what the mod
/// draws, in every state, so no view passes for one of Coqo's own.
#[test]
fn a_mods_pane_and_tab_carry_the_mod_marker() {
    let mut ui = Ui::open();
    let dir = ui.mod_folder(&notes_script());
    ui.install(&dir);
    ui.show_pane();
    let marker = |ui: &mut Ui, scope: &str| {
        let (scope, id) = (name(scope), name("mod-view-marker"));
        ui.frame(|window, _| {
            window.try_find(scope.clone())?;
            window
                .within(scope)
                .try_find(id)
                .map(|e| e.label().unwrap_or_default().to_owned())
        })
    };
    assert_eq!(
        marker(&mut ui, "mod-pane-me.notes-recent").as_deref(),
        Some("Mod · Notes")
    );
    ui.in_window(|window, cx| actions::open_tab(ID, "board", Value::Null, window, cx));
    let scope = "mod-tab-me.notes-board";
    ui.wait_until(|ui| assert!(ui.shows_in(scope, "mv-text-0")));
    assert_eq!(marker(&mut ui, scope).as_deref(), Some("Mod · Notes"));
    // Turned off, the state screen keeps it.
    ui.disable();
    ui.wait_until(|ui| assert!(ui.shows_in(scope, "mod-view-settings")));
    assert_eq!(marker(&mut ui, scope).as_deref(), Some("Mod · Notes"));
}

// ---- panes ------------------------------------------------------------------

#[test]
fn a_pane_comes_and_goes_with_its_mod_and_a_click_opens_a_file_at_a_line() {
    let mut ui = Ui::open();
    let dir = ui.mod_folder(&notes_script());
    assert!(!ui.panes().contains(&pane_id(ID, PANE)));
    ui.install(&dir);
    ui.wait_until(|ui| {
        let panes = ui.panes();
        let at = panes.iter().position(|p| *p == pane_id(ID, PANE));
        assert_eq!(at, Some(panes.len() - 1), "after Coqo's own: {panes:?}");
    });
    let surface = ui.show_pane();
    assert_eq!(
        ui.cx.read(|cx| surface.read(cx).title(cx)),
        "Recent",
        "the manifest's title"
    );

    // The click goes to the mod, which answers with a file at line 2.
    ui.click_in("mod-pane-me.notes-recent", "mv-row-0.0");
    let editor = ui.wait_until(|ui| {
        let tab = ui.active_tab().expect("a tab");
        let editor = tab.downcast::<FileEditor>().expect("a file");
        assert_eq!(
            ui.cx.read(|cx| editor.read(cx).path().to_owned()),
            "src/main.rs"
        );
        editor
    });
    ui.wait_until(|ui| assert_eq!(ui.cx.read(|cx| editor.read(cx).cursor_line(cx)), Some(1)));

    // Off: the pane is gone, and its view (so the instance) with it.
    ui.disable();
    ui.wait_until(|ui| {
        assert!(!ui.panes().contains(&pane_id(ID, PANE)));
        assert!(!ui.shows("sidebar-mod:me.notes:recent"));
        assert!(ui.pane_surface().is_none());
    });
}

// ---- the sample mod ---------------------------------------------------------

/// The sample mod in this repository, `examples/mods/git-glance`.
fn sample_mod() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/mods/git-glance")
        .canonicalize()
        .unwrap()
}

/// Whether `node` 18 or newer is on `PATH` to run the sample. Without it
/// the test skips, except on CI, which has Node and must run it.
fn sample_runs() -> bool {
    let version = std::process::Command::new("node")
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    let major = version.as_deref().and_then(|v| {
        v.trim_start_matches('v')
            .split('.')
            .next()
            .and_then(|m| m.parse::<u32>().ok())
    });
    if major.is_some_and(|m| m >= 18) {
        return true;
    }
    let why = format!("needs node 18 or newer on PATH, found {version:?}");
    assert!(std::env::var_os("CI").is_none(), "CI must run it: {why}");
    eprintln!("skipping the sample mod's UI test: {why}");
    false
}

/// The sample, run by the real `node`: its pane in a window lists the
/// project's commits, and a click on one opens that commit.
#[test]
fn the_sample_mods_pane_lists_the_commits_and_a_click_opens_one() {
    if !sample_runs() {
        return;
    }
    let mut ui = Ui::open();
    let repo = coqo_git::testing::Fixture::init(&ui.fixture.project);
    let oid = repo.commit_all("Demo project");
    ui.install(&sample_mod());

    let pane = pane_id("example.git-glance", "recent");
    ui.open_pane(&pane);
    let scope = "mod-pane-example.git-glance-recent";
    ui.wait_until(|ui| assert!(ui.shows_in(scope, "mv-row-0.0.0")));

    ui.click_in(scope, "mv-row-0.0.0");
    ui.wait_until(|ui| {
        let tab = ui.active_tab().expect("a tab");
        let commit = tab
            .downcast::<crate::git::commit::CommitTab>()
            .expect("the commit's tab");
        assert_eq!(ui.cx.read(|cx| commit.read(cx).oid().to_owned()), oid);
    });
}

#[test]
fn the_pane_follows_the_window_to_another_workspace() {
    let mut ui = Ui::open();
    let mut script = notes_script();
    script["trees"]["recent"] = json!({ "type": "list", "children": [
        { "type": "row", "key": "ws", "title": "in {workspace}" } ] });
    let dir = ui.mod_folder(&script);
    ui.install(&dir);
    let surface = ui.show_pane();
    let (first, _) = ui.workspace().unwrap();
    let tree_of = |ui: &mut Ui, s: &Entity<ModSurface>| {
        ui.cx.read(|cx| {
            s.read(cx)
                .last_update()
                .and_then(|u| u.tree.clone())
                .map(|t| t["children"][0]["title"].as_str().unwrap_or("").to_owned())
        })
    };
    assert_eq!(tree_of(&mut ui, &surface), Some(format!("in {first}")));

    let other = ui.fixture.folder("other");
    let workspaces = ui.cx.read(|cx| Workspaces::global(cx).unwrap());
    ui.cx
        .update(|cx| workspaces.update(cx, |w, cx| w.open_path(other, cx)));
    let second = ui.wait_until(|ui| {
        let (id, _) = ui.workspace().unwrap();
        assert_ne!(id, first);
        id
    });
    // The window shows the pane again, subscribed for the new workspace.
    ui.open_pane(&pane_id(ID, PANE));
    ui.wait_until(|ui| {
        let surface = ui.pane_surface().expect("the pane");
        assert_eq!(
            ui.cx.read(|cx| surface.read(cx).workspace().cloned()),
            Some(second.clone())
        );
        assert_eq!(tree_of(ui, &surface), Some(format!("in {second}")));
    });
}

// ---- tabs -------------------------------------------------------------------

#[test]
fn a_mod_alert_opens_its_tab_with_its_params() {
    use coqo_protocol::methods::alerts::{Alert, AlertId, AlertKind, AlertTarget};
    let mut ui = Ui::open();
    let dir = ui.mod_folder(&notes_script());
    ui.install(&dir);
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Running)));
    let alert = Alert {
        id: AlertId(1),
        workspace: None,
        session: None,
        source: format!("mod.{ID}"),
        key: "k".into(),
        kind: AlertKind::NeedsYou,
        title: "Look at the board".into(),
        body: None,
        target: Some(AlertTarget::ModTab {
            mod_id: ID.into(),
            tab: "board".into(),
            params: json!({ "n": 7 }),
        }),
        created_at: 1,
        updated_at: 1,
        read: false,
        dismissed: false,
        resolved_at: None,
        seq: 1,
    };
    let shell = ui.shell.clone();
    ui.cx
        .update_window(ui.window, |_, window, cx| {
            shell.update(cx, |shell, cx| shell.open_alert(alert, window, cx))
        })
        .unwrap();
    let tab = ui.wait_until(|ui| {
        ui.active_tab()
            .unwrap()
            .downcast::<ModTab>()
            .expect("a mod tab")
    });
    ui.cx.read(|cx| {
        assert_eq!(
            AnyTab::new(tab).save(cx),
            json!({ "mod": ID, "tab": "board", "params": { "n": 7 } })
        );
    });
}

#[test]
fn a_saved_mod_tab_restores_in_every_state_and_comes_back_to_life() {
    let mut ui = Ui::open();
    let dir = ui.mod_folder(&notes_script());
    ui.install(&dir);
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Running)));
    ui.in_window(|window, cx| actions::open_tab(ID, "board", json!({ "n": 1 }), window, cx));
    let tab = ui.wait_until(|ui| {
        let tab = ui
            .active_tab()
            .unwrap()
            .downcast::<ModTab>()
            .expect("a mod tab");
        assert_eq!(state_of(ui, &tab), Some(ViewState::Ready));
        tab
    });
    let (workspace, _) = ui.workspace().unwrap();
    ui.cx.read(|cx| {
        let tab = AnyTab::new(tab.clone());
        assert_eq!(tab.title(cx), "Board");
        assert_eq!(
            tab.save(cx),
            json!({ "mod": ID, "tab": "board", "params": { "n": 1 } })
        );
    });
    assert!(ui.shows_in("mod-tab-me.notes-board", "mv-text-0"));
    let tree = ui.cx.read(|cx| {
        tab.read(cx)
            .surface()
            .read(cx)
            .last_update()
            .unwrap()
            .tree
            .clone()
    });
    assert_eq!(tree.unwrap()["text"], format!("board of {workspace}"));

    // The saved layout restores a ModTab in every state.
    let dock = ui.dock();
    let layout = ui.cx.read(|cx| dock.read(cx).snapshot(cx));
    let restore = |ui: &mut Ui| -> Entity<ModTab> {
        let layout = layout.clone();
        ui.in_window(|window, cx| {
            let dock = cx.new(|cx| Dock::restore(layout, window, cx));
            let dock = dock.read(cx);
            let id = dock
                .find_tab(tab::KIND, &tab::key(ID, "board", &json!({ "n": 1 })), cx)
                .expect("restored");
            dock.tab(id)
                .unwrap()
                .downcast::<ModTab>()
                .expect("a mod tab")
        })
    };
    assert_ne!(restore(&mut ui).entity_id(), tab.entity_id());
    ui.disable();
    let off = restore(&mut ui);
    ui.wait_until(|ui| {
        assert_eq!(state_of(ui, &off), Some(ViewState::Off));
        assert_eq!(state_of(ui, &tab), Some(ViewState::Off));
    });

    set_script(&dir, &json!({ "crash": true }));
    ui.enable();
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Crashed)));
    let crashed = restore(&mut ui);
    ui.wait_until(|ui| {
        assert_eq!(state_of(ui, &crashed), Some(ViewState::Crashed));
        let message = ui.cx.read(|cx| {
            crashed
                .read(cx)
                .surface()
                .read(cx)
                .last_update()
                .unwrap()
                .message
                .clone()
        });
        assert!(message.unwrap().contains("boom"), "the stderr lines");
    });

    ui.remove();
    let missing = restore(&mut ui);
    ui.wait_until(|ui| {
        assert_eq!(state_of(ui, &missing), Some(ViewState::Missing));
        assert_eq!(state_of(ui, &off), Some(ViewState::Missing));
    });

    // Installed again, every tab comes back.
    set_script(&dir, &notes_script());
    ui.install(&dir);
    ui.wait_until(|ui| {
        for t in [&tab, &off, &crashed, &missing] {
            assert_eq!(state_of(ui, t), Some(ViewState::Ready));
        }
    });
}

#[test]
fn a_tab_shows_its_state_with_a_way_out() {
    let mut ui = Ui::open();
    let dir = ui.mod_folder(&json!({ "crash": true }));
    ui.install(&dir);
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Crashed)));
    ui.in_window(|window, cx| actions::open_tab(ID, "board", Value::Null, window, cx));
    let scope = "mod-tab-me.notes-board";
    ui.wait_until(|ui| {
        assert!(ui.shows_in(scope, "mod-view-restart"));
        assert!(ui.shows_in(scope, "mod-view-log"));
        assert!(ui.shows_in(scope, "mod-view-fold"));
    });
    assert!(!ui.shows_in(scope, "mod-view-lines"), "folded");
    ui.click_in(scope, "mod-view-fold");
    ui.wait_until(|ui| assert!(ui.shows_in(scope, "mod-view-lines")));

    // Restart with a script that works: the tab comes back.
    set_script(&dir, &notes_script());
    ui.click_in(scope, "mod-view-restart");
    ui.wait_until(|ui| {
        assert_eq!(ui.mod_state(), Some(ModState::Running));
        assert!(ui.shows_in(scope, "mv-text-0"));
    });

    // Off: Open Mods settings opens the page at the card.
    ui.disable();
    ui.wait_until(|ui| assert!(ui.shows_in(scope, "mod-view-settings")));
    ui.click_in(scope, "mod-view-settings");
    ui.wait_until(|ui| {
        assert!(ui.shows("settings-mods"));
        assert!(ui.shows("mod-card-me.notes"));
    });
}

#[test]
fn an_event_that_fails_says_so_in_the_view_only() {
    let mut ui = Ui::open();
    let mut script = notes_script();
    script["fail"] = json!({ "open-main": "no such note" });
    let dir = ui.mod_folder(&script);
    ui.install(&dir);
    let surface = ui.show_pane();
    let before = ui.tab_count();
    ui.click_in("mod-pane-me.notes-recent", "mv-row-0.0");
    ui.wait_until(|ui| {
        assert!(ui.shows_in("mod-pane-me.notes-recent", "mod-view-notice"));
        let notice = ui
            .cx
            .read(|cx| surface.read(cx).notice().map(str::to_owned));
        assert!(notice.unwrap().contains("no such note"));
    });
    assert_eq!(ui.tab_count(), before);
    assert_eq!(ui.notice(), None, "not over the workbench");
}

// ---- commands ----------------------------------------------------------------

#[test]
fn mod_commands_are_in_the_palette_under_the_mods_name_and_take_user_keys() {
    let mut ui = Ui::open_with_keys(Some("\"mod.me.notes.open\" = \"ctrl+alt+n\"\n"));
    let dir = ui.mod_folder(&notes_script());
    ui.install(&dir);
    let open = command_id(ID, "open");
    ui.wait_until(|ui| {
        let keys = ui.cx.read(|cx| {
            let registry = cx.try_global::<crate::commands::CommandRegistry>().unwrap();
            let c = registry.get(&open).expect("registered");
            assert_eq!(c.category, "Notes");
            assert_eq!(c.title, "Open board");
            registry.keys_of(&open)
        });
        assert_eq!(keys, ["ctrl-alt-n"]);
    });
    // The palette lists both, under the mod's name.
    let dock = ui.dock();
    let focus = ui
        .cx
        .read(|cx| coqo_ui::gpui::Focusable::focus_handle(dock.read(cx), cx));
    let ranked = ui.frame(|window, cx| {
        let scope = crate::commands::PaletteScope::capture(
            Some(focus.clone()),
            dock.downgrade(),
            None,
            window,
            cx,
        );
        crate::commands::rank("Notes", &scope, cx)
    });
    for title in ["Open board", "Jump to main"] {
        assert!(
            ranked
                .iter()
                .any(|i| i.title == title && i.prefix.as_deref() == Some("Notes")),
            "{title}: {ranked:?}"
        );
    }

    // The key opens the tab, without asking the mod.
    ui.frame(|window, cx| window.press("ctrl-alt-n", cx));
    ui.wait_until(|ui| {
        let tab = ui.active_tab().expect("a tab");
        assert!(tab.downcast::<ModTab>().is_some());
    });

    // A command without a tab asks the mod, and performs its answer.
    ui.frame(|window, cx| {
        let scope = crate::commands::PaletteScope::capture(
            Some(focus.clone()),
            dock.downgrade(),
            None,
            window,
            cx,
        );
        crate::commands::run(&command_id(ID, "jump"), &scope, window, cx)
    });
    ui.wait_until(|ui| {
        let tab = ui.active_tab().expect("a tab");
        let editor = tab.downcast::<FileEditor>().expect("a file");
        assert_eq!(
            ui.cx.read(|cx| editor.read(cx).path().to_owned()),
            "src/lib.rs"
        );
    });

    // Off, the commands leave the palette and their keys do nothing.
    ui.disable();
    ui.wait_until(|ui| {
        let gone = ui.cx.read(|cx| {
            cx.try_global::<crate::commands::CommandRegistry>()
                .unwrap()
                .get(&open)
                .is_none()
        });
        assert!(gone);
    });
}

// ---- status items --------------------------------------------------------------

/// What the status bar's start shows of `ui`'s mod item, if anything: its
/// label.
fn status_label(ui: &mut Ui) -> Option<String> {
    let id = name(&super::status::item_id(ID, "count"));
    ui.frame(|window, _| {
        window
            .try_find(id)
            .map(|e| e.label().unwrap_or_default().to_owned())
    })
}

fn status_slots(ui: &mut Ui) -> Vec<String> {
    ui.cx.read(|cx| {
        coqo_ui::slots::Slots::ids(cx, coqo_ui::slots::Slot::StatusBarStart)
            .into_iter()
            .map(|id| id.to_string())
            .collect()
    })
}

#[test]
fn a_status_item_shows_updates_hides_performs_its_click_and_goes_with_its_mod() {
    let mut ui = Ui::open();
    let mut script = notes_script();
    script["status"] = json!([{ "item": "count", "text": "3 changed", "tone": "warn",
        "icon": "git-branch", "tooltip": "3 files changed in this workspace",
        "onClick": { "type": "command", "id": "jump" } }]);
    script["commandStatus"] = json!({ "jump": [
        [{ "item": "count", "text": "4 changed", "tone": "ok",
           "onClick": { "type": "command", "id": "jump" } }],
        [{ "item": "count", "text": "" }],
    ] });
    let dir = ui.mod_folder(&script);
    let item = super::status::item_id(ID, "count");
    assert!(!status_slots(&mut ui).contains(&item));
    ui.install(&dir);

    // In the status bar's start, after Coqo's own items, with its text and
    // tone.
    ui.wait_until(|ui| {
        let slots = status_slots(ui);
        assert_eq!(slots.last(), Some(&item), "after Coqo's own: {slots:?}");
        assert_eq!(status_label(ui).as_deref(), Some("3 changed"));
    });
    let tone = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            Mods::global(cx)
                .unwrap()
                .read(cx)
                .status(ID, "count", None)
                .and_then(|c| c.tone)
        })
    };
    assert_eq!(tone(&mut ui), Some(coqo_protocol::modview::Tone::Warn));

    // A click performs its action: the command, whose answer opens a file;
    // the mod updates the item as it runs.
    ui.click(&item);
    ui.wait_until(|ui| {
        let tab = ui.active_tab().expect("a tab");
        let editor = tab.downcast::<FileEditor>().expect("a file");
        assert_eq!(
            ui.cx.read(|cx| editor.read(cx).path().to_owned()),
            "src/lib.rs"
        );
        assert_eq!(status_label(ui).as_deref(), Some("4 changed"));
    });
    assert_eq!(tone(&mut ui), Some(coqo_protocol::modview::Tone::Ok));

    // `""` hides it; the slot stays while the mod is on.
    ui.fixture.daemon.with_client(async |client| {
        client
            .request::<mm::RunCommand>(mm::RunCommandParams {
                mod_id: ID.into(),
                command: "jump".into(),
                workspace: None,
            })
            .await
            .unwrap();
    });
    ui.wait_until(|ui| assert_eq!(status_label(ui), None));
    assert!(status_slots(&mut ui).contains(&item));

    // Off: the slot goes.
    ui.disable();
    ui.wait_until(|ui| assert!(!status_slots(ui).contains(&item)));
}

/// A status item set for a workspace shows only in windows on it, wins there
/// over the global value, and `""` hides it there (#1000).
#[test]
fn a_status_item_set_for_a_workspace_shows_only_in_its_windows() {
    let mut ui = Ui::open();
    let dir = ui.mod_folder(&notes_script());
    ui.install(&dir);
    ui.wait_until(|ui| assert!(status_slots(ui).contains(&super::status::item_id(ID, "count"))));
    let (first, _) = ui.workspace().expect("a workspace");

    // A second window on another folder.
    let other = ui.fixture.folder("other-service");
    let (second, second_shell) = ui.cx.update(|cx| {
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
        .expect("open the second window")
    });
    let workspaces = ui.cx.read(|cx| second_shell.read(cx).workspaces().clone());
    ui.cx
        .update(|cx| workspaces.update(cx, |w, cx| w.open_path(other, cx)));
    let second_id = ui.wait_until(|ui| {
        ui.cx
            .read(|cx| workspaces.read(cx).current().map(|c| c.id.clone()))
            .expect("the second window's workspace")
    });
    assert_ne!(first, second_id);

    let label = |ui: &mut Ui, handle: AnyWindowHandle| -> Option<String> {
        let id = name(&super::status::item_id(ID, "count"));
        ui.cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window
                    .try_find(id)
                    .map(|e| e.label().unwrap_or_default().to_owned())
            })
            .unwrap()
    };
    let (w1, w2) = (ui.window, second);
    let set = |ui: &mut Ui, items: Vec<(Option<&WorkspaceId>, &str)>| {
        let items = items
            .into_iter()
            .map(
                |(ws, text)| coqo_protocol::methods::mods::ModStatusContent {
                    mod_id: ID.into(),
                    item: "count".into(),
                    text: text.into(),
                    tone: None,
                    icon: None,
                    tooltip: None,
                    on_click: None,
                    workspace: ws.map(|w| w.0.clone()),
                },
            )
            .collect();
        ui.cx.update(|cx| {
            Mods::global(cx)
                .unwrap()
                .update(cx, |m, cx| m.set_status(items, cx));
        });
    };

    // Per workspace: each window its own; global: both.
    set(
        &mut ui,
        vec![(Some(&first), "3 changed"), (Some(&second_id), "1 changed")],
    );
    ui.wait_until(|ui| {
        assert_eq!(label(ui, w1).as_deref(), Some("3 changed"));
        assert_eq!(label(ui, w2).as_deref(), Some("1 changed"));
    });
    set(&mut ui, vec![(None, "all"), (Some(&first), "3 changed")]);
    ui.wait_until(|ui| {
        assert_eq!(label(ui, w1).as_deref(), Some("3 changed"));
        assert_eq!(label(ui, w2).as_deref(), Some("all"));
    });
    // `""` for a workspace hides it there only.
    set(&mut ui, vec![(None, "all"), (Some(&first), "")]);
    ui.wait_until(|ui| {
        assert_eq!(label(ui, w1), None);
        assert_eq!(label(ui, w2).as_deref(), Some("all"));
    });
    // Only one workspace's value: the other window shows nothing.
    set(&mut ui, vec![(Some(&second_id), "1 changed")]);
    ui.wait_until(|ui| {
        assert_eq!(label(ui, w1), None);
        assert_eq!(label(ui, w2).as_deref(), Some("1 changed"));
    });
}

// ---- refusals ----------------------------------------------------------------

#[test]
fn refused_actions_do_nothing_but_say_so() {
    let mut ui = Ui::open();
    let dir = ui.mod_folder(&notes_script());
    ui.install(&dir);
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Running)));
    let (workspace, _) = ui.workspace().unwrap();
    let origin = Origin {
        mod_id: ID.into(),
        workspace: Some(workspace),
    };
    let before = ui.tab_count();
    for (action, says) in [
        (
            json!({ "type": "open_file", "path": "../secret.txt" }),
            "outside this workspace",
        ),
        (
            json!({ "type": "open_file", "path": "/etc/passwd", "line": 1 }),
            "outside this workspace",
        ),
        (
            json!({ "type": "open_url", "url": "file:///etc/passwd" }),
            "only http and https",
        ),
        (
            json!({ "type": "open_tab", "tab": "dashboard" }),
            "opens only its own",
        ),
        (
            json!({ "type": "command", "id": "git.push" }),
            "runs only its own",
        ),
    ] {
        let action: ViewAction = serde_json::from_value(action).unwrap();
        let origin = origin.clone();
        ui.in_window(|window, cx| actions::perform(action, &origin, window, cx));
        ui.wait_until(|ui| {
            let notice = ui.notice().expect("said over the workbench");
            assert!(notice.starts_with("Notes: "), "{notice}");
            assert!(notice.contains(says), "{notice}");
        });
        assert_eq!(ui.tab_count(), before, "nothing opened");
    }
}

/// #1022: a mod that answers a command with another command would keep
/// itself "answering a gesture" for ever, and could act long after the
/// click. The answer is refused, so the command runs once.
#[test]
fn a_command_answered_with_a_command_runs_once() {
    let mut ui = Ui::open();
    let mut script = notes_script();
    script["commands"] = json!({ "jump": { "type": "command", "id": "jump" } });
    // Each run of `jump` sets the status item to its count before it answers.
    script["commandStatus"] = json!({ "jump": (1..=5)
        .map(|n| vec![json!({ "item": "count", "text": format!("run {n}") })])
        .collect::<Vec<_>>() });
    let dir = ui.mod_folder(&script);
    ui.install(&dir);
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Running)));
    let before = ui.tab_count();
    ui.in_window(|window, cx| actions::run_command(ID, "jump", window, cx));
    ui.wait_until(|ui| {
        let notice = ui.notice().expect("said over the workbench");
        assert!(notice.starts_with("Notes: "), "{notice}");
        assert!(notice.contains("answered with a command"), "{notice}");
        assert_eq!(status_label(ui).as_deref(), Some("run 1"));
    });
    // Another command through the mod: whatever the window had sent before
    // it, the mod has handled when it answers.
    ui.fixture.daemon.with_client(async |client| {
        client
            .request::<mm::RunCommand>(mm::RunCommandParams {
                mod_id: ID.into(),
                command: "open".into(),
                workspace: None,
            })
            .await
            .unwrap();
    });
    ui.settle();
    assert_eq!(status_label(&mut ui).as_deref(), Some("run 1"));
    assert_eq!(ui.tab_count(), before, "nothing opened");
}

// ---- the log and Settings ------------------------------------------------------

#[test]
fn the_log_tab_shows_the_backlog_then_new_lines() {
    let mut ui = Ui::open();
    let dir = ui.mod_folder(&notes_script());
    ui.install(&dir);
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Running)));
    ui.in_window(|window, cx| actions::open_log(ID, window, cx));
    let log = ui.wait_until(|ui| {
        let tab = ui.active_tab().unwrap();
        assert_eq!(ui.cx.read(|cx| tab.title(cx)), "Notes log");
        let log = tab.downcast::<ModLogTab>().expect("the log");
        let count = ui.cx.read(|cx| {
            log.read(cx)
                .lines()
                .iter()
                .filter(|l| l.text.starts_with("got initialize"))
                .count()
        });
        assert_eq!(count, 1, "the backlog");
        log
    });
    assert!(ui.shows("mod-log"));
    ui.restart();
    ui.wait_until(|ui| {
        let count = ui.cx.read(|cx| {
            log.read(cx)
                .lines()
                .iter()
                .filter(|l| l.text.starts_with("got initialize"))
                .count()
        });
        assert_eq!(count, 2, "a new line after the restart");
    });
}

#[test]
fn restart_in_the_settings_card_clears_crashed() {
    use crate::settings::mods::ModsPage;
    let mut ui = Ui::open();
    let dir = ui.mod_folder(&json!({ "crash": true }));
    ui.install(&dir);
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Crashed)));
    ui.in_window(|window, cx| actions::open_settings(ID, window, cx));
    ui.wait_until(|ui| assert!(ui.shows("mod-card-me.notes")));
    let page = ui.cx.read(|cx| {
        let dock = ui.shell.read(cx).dock().read(cx);
        let tab = dock.active_tab().and_then(|id| dock.tab(id)).unwrap();
        let settings = tab
            .downcast::<crate::settings::page::SettingsPage>()
            .unwrap();
        settings
            .read(cx)
            .custom_page_view(crate::settings::mods::PAGE)
            .unwrap()
            .downcast::<ModsPage>()
            .unwrap()
    });
    ui.wait_until(|ui| {
        assert_eq!(
            ui.cx.read(|cx| page.read(cx).revealed().map(str::to_owned)),
            Some(ID.into())
        );
    });

    set_script(&dir, &notes_script());
    ui.click("mod-more-me.notes");
    ui.wait_until(|ui| {
        assert!(ui.shows("mod-restart-me.notes") && ui.shows("mod-show-log-me.notes"))
    });
    ui.click("mod-restart-me.notes");
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Running)));

    // Show log opens the log tab.
    ui.click("mod-more-me.notes");
    ui.wait_until(|ui| assert!(ui.shows("mod-show-log-me.notes")));
    ui.click("mod-show-log-me.notes");
    ui.wait_until(|ui| {
        let tab = ui.active_tab().unwrap();
        assert!(tab.downcast::<ModLogTab>().is_some());
    });
}

// ---- screenshots ---------------------------------------------------------------

mod proposals;

/// A mod's pane in the sidebar beside its tab, its status items, and a
/// crashed mod's tab, in both themes. Needs a GPU: `COQO_SHOT_DIR=… cargo
/// test -p coqo --bin coqo mods::tests::mod_screenshots -- --ignored`.
#[test]
#[ignore = "needs a GPU"]
fn mod_screenshots() {
    use coqo_protocol::methods::mods::{
        ModContributions, ModInfo, ModPane as Pane, ModStatusContent, ModStatusItem, ModTab as Tab,
        StatusSide, ViewUpdate,
    };
    use coqo_ui::test::render_offscreen;

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let info = |id: &str, name: &str, state: ModState, tab: (&str, &str)| ModInfo {
        secrets_withheld: false,
        id: id.into(),
        name: name.into(),
        version: "0.2.0".into(),
        description: None,
        authors: vec![],
        homepage: None,
        source: mm::ModSource::Local(LocalSource {
            path: format!("/home/me/code/{name}").to_lowercase(),
        }),
        pin: None,
        previous: None,
        upstream: None,
        state,
        message: None,
        problems: vec![],
        consent: None,
        contributions: ModContributions {
            tabs: vec![Tab {
                id: tab.0.into(),
                title: tab.1.into(),
                icon: Some("layout-grid".into()),
            }],
            panes: vec![Pane {
                id: "mine".into(),
                title: "Tickets".into(),
                order: 20,
                icon: None,
            }],
            status_items: vec![
                ModStatusItem {
                    id: "review".into(),
                    side: StatusSide::Start,
                    order: 0,
                },
                ModStatusItem {
                    id: "sprint".into(),
                    side: StatusSide::End,
                    order: 0,
                },
            ],
            ..ModContributions::default()
        },
    };
    let status = |item: &str, text: &str, tone, icon: &str| ModStatusContent {
        mod_id: "acme.tickets".into(),
        item: item.into(),
        text: text.into(),
        tone: Some(tone),
        icon: Some(icon.into()),
        tooltip: Some(format!("{text}: open the board")),
        on_click: Some(json!({ "type": "open_tab", "tab": "board" })),
        workspace: None,
    };
    let statuses = vec![
        status(
            "review",
            "T-412 in review",
            coqo_protocol::modview::Tone::Info,
            "git-pull-request",
        ),
        status(
            "sprint",
            "Sprint 48 · 2 blocked",
            coqo_protocol::modview::Tone::Warn,
            "layout-grid",
        ),
    ];
    let mut deploys = info(
        "acme.deploys",
        "Deploys",
        ModState::Crashed,
        ("status", "Deploys"),
    );
    deploys.contributions.panes.clear();
    let crash = "exited with code 1: Error: Cannot find module 'main.js'\n\
        at Module._resolveFilename (node:internal/modules/cjs/loader:1145:15)\n\
        at Module._load (node:internal/modules/cjs/loader:986:27)\n\
        at node:internal/main/run_main_module:28:49";
    let list = vec![
        info(
            "acme.tickets",
            "Tickets",
            ModState::Running,
            ("board", "Ticket board"),
        ),
        deploys,
    ];
    let row = |key: &str, title: &str, detail: &str, status: &str, badge: Option<(&str, &str)>| {
        let mut row = json!({ "type": "row", "key": key, "title": title, "detail": detail,
            "status": status, "icon": "ticket" });
        if let Some((text, tone)) = badge {
            row["badges"] = json!([{ "text": text, "tone": tone }]);
        }
        row
    };
    let pane_tree = json!({ "type": "stack", "children": [
        { "type": "stack", "direction": "horizontal", "children": [
            { "type": "input", "id": "q", "placeholder": "Filter tickets" },
            { "type": "select", "id": "who", "value": "me", "options": [
                { "value": "me", "label": "Mine" }, { "value": "all", "label": "All" } ] } ] },
        { "type": "section", "title": "In progress", "children": [ { "type": "list", "children": [
            row("T-412", "Retry flaky uploads", "2h", "running", Some(("review", "info"))),
            row("T-398", "Cache the symbol index", "1d", "warn", None),
        ] } ] },
        { "type": "section", "title": "Next", "children": [ { "type": "list", "children": [
            row("T-420", "Split the settings page", "3d", "info", None),
            row("T-377", "Telemetry opt-out copy", "1w", "ok", Some(("docs", "muted"))),
        ] } ] },
    ] });
    let tab_tree = json!({ "type": "stack", "children": [
        { "type": "heading", "text": "Ticket board", "level": 1 },
        { "type": "text", "text": "Tickets of this workspace, linked to the code they touch.", "tone": "muted" },
        { "type": "table",
          "columns": [ { "id": "id", "title": "Ticket" }, { "id": "title", "title": "Title" },
                       { "id": "state", "title": "State" }, { "id": "age", "title": "Age", "align": "end" } ],
          "rows": [
            { "key": "T-412", "cells": { "id": "T-412", "title": "Retry flaky uploads",
              "state": { "text": "in review", "tone": "info" }, "age": "2h" } },
            { "key": "T-398", "cells": { "id": "T-398", "title": "Cache the symbol index",
              "state": { "text": "blocked", "tone": "warn" }, "age": "1d" } },
            { "key": "T-420", "cells": { "id": "T-420", "title": "Split the settings page",
              "state": { "text": "next", "tone": "muted" }, "age": "3d" } } ] },
        { "type": "progress", "value": 0.4, "label": "Sprint 48: 4 of 10 done" },
    ] });
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for crashed in [false, true] {
            let (list, pane_tree, tab_tree) = (list.clone(), pane_tree.clone(), tab_tree.clone());
            let statuses = statuses.clone();
            let image = render_offscreen(appearance, size(1440., 900.), move |window, cx| {
                crate::shell::init(cx);
                let mods = Mods::global(cx).unwrap();
                mods.update(cx, |m, cx| {
                    m.set_list(list, cx);
                    m.set_status(statuses, cx);
                });
                let store = Rc::new(MemoryLayoutStore::default());
                let shell = cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx));
                let ready = |tree: &Value, title: Option<&str>| ViewUpdate {
                    instance: 1,
                    state: ViewState::Ready,
                    tree: Some(tree.clone()),
                    title: title.map(Into::into),
                    message: None,
                };
                let pane = shell
                    .update(cx, |s, cx| s.show_pane("mod:acme.tickets:mine", window, cx))
                    .and_then(|v| v.downcast::<ModSurface>().ok())
                    .expect("the mod's pane");
                pane.update(cx, |s, cx| {
                    s.set_update_for_tests(ready(&pane_tree, None), window, cx)
                });
                let dock = shell.read(cx).dock().clone();
                let board = tab::new("acme.tickets", "board", Value::Null, window, cx);
                let surface = board
                    .downcast::<ModTab>()
                    .unwrap()
                    .read(cx)
                    .surface()
                    .clone();
                surface.update(cx, |s, cx| {
                    s.set_update_for_tests(ready(&tab_tree, None), window, cx)
                });
                dock.update(cx, |d, cx| d.open_tab(board, window, cx));
                if crashed {
                    let status = tab::new("acme.deploys", "status", Value::Null, window, cx);
                    let surface = status
                        .downcast::<ModTab>()
                        .unwrap()
                        .read(cx)
                        .surface()
                        .clone();
                    surface.update(cx, |s, cx| {
                        let update = ViewUpdate {
                            instance: 2,
                            state: ViewState::Crashed,
                            tree: None,
                            title: None,
                            message: Some(crash.into()),
                        };
                        s.set_update_for_tests(update, window, cx);
                        s.unfold_for_tests(cx);
                    });
                    dock.update(cx, |d, cx| d.open_tab(status, window, cx));
                }
                shell
            })
            .expect("offscreen render");
            let what = if crashed { "crashed" } else { "pane-and-tab" };
            let path = dir.join(format!("mods-{what}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}

/// The sample mod (`examples/mods/git-glance`) as it runs: its pane and its
/// tab (after a search) beside its status item, and its card in Settings →
/// Mods with its own settings open, in both themes. What is drawn is what
/// the real mod sent a test daemon for a demo repository; the windows are
/// drawn offscreen. Needs a GPU and Node:
/// `COQO_SHOT_DIR=docs/mods/screenshots cargo test -p coqo --bin coqo
/// mods::tests::sample_screenshots -- --ignored`.
#[test]
#[ignore = "needs a GPU"]
fn sample_screenshots() {
    use coqo_protocol::methods::mods::{ListParams, ModStatusContent, ViewParams, ViewUpdate};
    use coqo_protocol::methods::workspace::{self as wsm, OpenParams};
    use coqo_protocol::modview::ViewEventKind;
    use coqo_protocol::modwire::{ViewEventParams, ViewKind};
    use coqo_ui::test::render_offscreen;
    use futures_util::StreamExt as _;

    assert!(sample_runs(), "the screenshots need node");
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let fixture = Fixture::new();
    let project = fixture.project.clone();
    let repo = coqo_git::testing::Fixture::init(&project);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let commit = |message: &str, ago: u64, edit: &dyn Fn()| {
        edit();
        repo.git(&["add", "-A"]);
        let date = format!("@{} +0000", now - ago);
        let out = std::process::Command::new("git")
            .args(["commit", "-q", "-m", message])
            .current_dir(&project)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    let w = |path: &str, text: &str| write(&project, path, text);
    commit("Start the demo project", 9 * 86400, &|| {});
    commit("Greet by name", 6 * 86400, &|| {
        w(
            "src/main.rs",
            "fn main() {\n\tlet name = std::env::args().nth(1);\n\tprintln!(\"hi {name:?}\");\n}\n",
        );
    });
    commit("Read the greeting from the config", 3 * 86400, &|| {
        w(
            "src/config.rs",
            "pub fn greeting() -> &'static str {\n\t\"hi\"\n}\n",
        );
    });
    commit("Fix the pager's off-by-one", 26 * 3600, &|| {
        w(
            "src/lib.rs",
            "pub fn f() {}\npub fn pages(n: usize) -> usize {\n\tn.div_ceil(20)\n}\n",
        );
    });
    commit("Document the flags in the README", 2 * 3600, &|| {
        w("README.md", "# Demo\n\nRun `demo <name>` to be greeted.\n");
    });
    repo.git(&["tag", "v0.2.0"]);
    w(
        "src/config.rs",
        "pub fn greeting() -> &'static str {\n\t\"hello\"\n}\n",
    );
    w(
        "src/lib.rs",
        "pub fn f() {}\npub fn pages(n: usize) -> usize {\n\tn.div_ceil(25)\n}\n",
    );
    repo.git(&["add", "src/lib.rs"]);
    w("CHANGELOG.md", "# Changelog\n\n- A friendlier greeting.\n");

    let sample = sample_mod();
    let (list, statuses, pane_tree, tab_tree) = fixture.daemon.with_client(async |client| {
        let source = ModSource::Local(LocalSource {
            path: sample.display().to_string(),
        });
        let plan = client
            .request::<mm::Inspect>(InspectParams {
                source: source.clone(),
            })
            .await
            .unwrap();
        client
            .request::<mm::Install>(InstallParams {
                source,
                enable: true,
                consent_sha256: Some(plan.consent.unwrap().consent_sha256),
                commit: None,
            })
            .await
            .unwrap();
        let workspace = client
            .request::<wsm::Open>(OpenParams {
                path: Some(project.display().to_string()),
                ..OpenParams::default()
            })
            .await
            .unwrap();
        let view = async |view: &str, kind| {
            client
                .subscribe::<mm::View>(
                    ViewParams {
                        mod_id: "example.git-glance".into(),
                        view: view.into(),
                        kind,
                        workspace: workspace.id.0.clone(),
                        params: Value::Null,
                    },
                    None,
                )
                .await
                .unwrap()
        };
        let until = async |sub: &mut coqo_protocol::Subscription<mm::View>,
                           done: &dyn Fn(&Value) -> bool|
               -> ViewUpdate {
            loop {
                let update = sub.next().await.unwrap().unwrap().event;
                if update.tree.as_ref().is_some_and(done) {
                    return update;
                }
            }
        };
        let mut pane = view("recent", ViewKind::Pane).await;
        let pane_tree = until(&mut pane, &|t| t.to_string().contains("Start the demo")).await;
        let mut tab = view("glance", ViewKind::Tab).await;
        let first = until(&mut tab, &|t| t.to_string().contains("CHANGELOG.md")).await;
        client
            .request::<mm::Event>(ViewEventParams {
                instance: first.instance,
                id: "search".into(),
                kind: ViewEventKind::Click,
                value: None,
                values: [("query".to_owned(), "greeting".to_owned())].into(),
            })
            .await
            .unwrap();
        let tab_tree = until(&mut tab, &|t| t.to_string().contains(" in 2 files")).await;
        let mut items = client
            .subscribe::<mm::StatusItems>(ListParams {}, None)
            .await
            .unwrap();
        let statuses: Vec<ModStatusContent> = loop {
            let now = items.next().await.unwrap().unwrap().event.items;
            if now.iter().any(|s| s.text == "3 changed") {
                break now;
            }
        };
        let list = client.request::<mm::List>(ListParams {}).await.unwrap();
        // The offscreen window has no workspace: show the project's value
        // there as if it were global.
        let statuses = statuses
            .into_iter()
            .filter(|s| s.workspace.as_deref() == Some(workspace.id.0.as_str()))
            .map(|s| ModStatusContent {
                workspace: None,
                ..s
            })
            .collect::<Vec<_>>();
        (list, statuses, pane_tree, tab_tree)
    });

    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let (mods, statuses) = (list.mods.clone(), statuses.clone());
        let (pane_tree, tab_tree) = (pane_tree.clone(), tab_tree.clone());
        let image = render_offscreen(appearance, size(1440., 900.), move |window, cx| {
            crate::shell::init(cx);
            let m = Mods::global(cx).unwrap();
            m.update(cx, |m, cx| {
                m.set_list(mods, cx);
                m.set_status(statuses, cx);
            });
            let store = Rc::new(MemoryLayoutStore::default());
            let shell = cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx));
            let pane = shell
                .update(cx, |s, cx| {
                    s.show_pane("mod:example.git-glance:recent", window, cx)
                })
                .and_then(|v| v.downcast::<ModSurface>().ok())
                .expect("the sample's pane");
            pane.update(cx, |s, cx| s.set_update_for_tests(pane_tree, window, cx));
            let dock = shell.read(cx).dock().clone();
            let glance = tab::new("example.git-glance", "glance", Value::Null, window, cx);
            let surface = glance
                .downcast::<ModTab>()
                .unwrap()
                .read(cx)
                .surface()
                .clone();
            surface.update(cx, |s, cx| s.set_update_for_tests(tab_tree, window, cx));
            dock.update(cx, |d, cx| d.open_tab(glance, window, cx));
            shell
        })
        .expect("offscreen render");
        let path = dir.join(format!("git-glance-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());

        let list = list.clone();
        let image = render_offscreen(appearance, size(900., 640.), move |window, cx| {
            cx.new(|cx| {
                let mut page = crate::settings::mods::ModsPage::new(window, cx);
                page.set_list_for_tests(list);
                page.open_settings("example.git-glance", window, cx);
                page
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("git-glance-settings-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}
