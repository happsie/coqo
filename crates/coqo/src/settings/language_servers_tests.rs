// SPDX-License-Identifier: Apache-2.0

//! The Language servers page's row states, headless: not installed (with
//! what Install fetches), installing with a progress bar, Coqo's install
//! with Update, Roll back and Remove, and yours.

use coqo_protocol::methods::langservers::{InUse, InstallOffer, ListResult, ManagedServer};
use coqo_protocol::methods::lsp::{CommandSource, Progress};
use coqo_ui::{
    Appearance,
    gpui::{
        AnyWindowHandle, Bounds, ElementId, Entity, Point, WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::*;

const MB: u64 = 1024 * 1024;

fn server(id: &str) -> ManagedServer {
    ManagedServer {
        id: id.into(),
        name: format!("{id} server"),
        languages: vec!["x".into()],
        in_use: None,
        installed: vec![],
        pinned: Some("2.0.0".into()),
        update: None,
        previous: None,
        offer: Some(InstallOffer {
            method: "archive".into(),
            what: "kotlin-server-271.3588.0.tar.gz".into(),
            version: "271.3588.0".into(),
            from: "https://download.jetbrains.com/language-server/kotlin-server/271.3588.0/kotlin-server-271.3588.0.tar.gz".into(),
            bytes: Some(358 * MB),
            approximate: false,
            runtime: None,
        }),
        blocked: None,
        installing: None,
        error: None,
        needs: None,
        tried: vec![],
        note: None,
    }
}

fn managed(version: &str) -> Option<InUse> {
    Some(InUse {
        path: format!("/data/language-servers/x/{version}/bin/x"),
        source: CommandSource::Managed,
        version: Some(version.into()),
    })
}

/// The four states of board 8's rows.
fn board() -> ListResult {
    let missing = server("missing");
    let mut installing = server("installing");
    installing.installing = Some(Progress {
        token: "install-installing".into(),
        title: "Installing".into(),
        message: Some("Downloading kotlin-server-271.3588.0.tar.gz".into()),
        percentage: Some(40),
    });
    let mut updatable = server("updatable");
    updatable.in_use = managed("1.0.0");
    updatable.installed = vec!["0.9.0".into(), "1.0.0".into()];
    updatable.previous = Some("0.9.0".into());
    updatable.update = Some("2.0.0".into());
    let mut yours = server("yours");
    yours.in_use = Some(InUse {
        path: "/usr/bin/gopls".into(),
        source: CommandSource::Path,
        version: None,
    });
    let mut blocked = server("blocked");
    blocked.blocked = Some("blocked server needs Node.js 18 or newer; none was found.".into());
    ListResult {
        servers: vec![missing, installing, updatable, yours, blocked],
    }
}

#[test]
fn row_texts_say_what_where_and_how_big() {
    let list = board();
    let [missing, installing, updatable, yours, blocked] = &list.servers[..] else {
        unreachable!()
    };
    assert_eq!(status(missing), "Not installed");
    assert_eq!(
        confirm(missing).unwrap(),
        "Install downloads kotlin-server-271.3588.0.tar.gz (358 MB) from \
         https://download.jetbrains.com/language-server/kotlin-server/271.3588.0/\
         kotlin-server-271.3588.0.tar.gz, checked against its pinned SHA-256."
    );
    assert_eq!(actions(missing), ["install"]);

    assert_eq!(status(installing), "Installing… 40%");
    assert_eq!(confirm(installing), None);
    assert_eq!(actions(installing), ["cancel"]);

    assert_eq!(status(updatable), "Installed 1.0.0 · managed by Coqo");
    assert!(confirm(updatable).unwrap().starts_with("Update downloads "));
    assert_eq!(actions(updatable), ["update", "rollback", "remove"]);

    assert_eq!(status(yours), "Yours · on your PATH · /usr/bin/gopls");
    assert_eq!(confirm(yours), None);
    assert!(actions(yours).is_empty(), "nothing to do to yours");

    // The project's own copy (#487).
    let mut project = yours.clone();
    project.in_use.as_mut().unwrap().source = CommandSource::Project;
    project.in_use.as_mut().unwrap().path = "/repo/node_modules/.bin/vtsls".into();
    assert_eq!(
        status(&project),
        "In the project · /repo/node_modules/.bin/vtsls"
    );
    assert!(
        actions(&project).is_empty(),
        "nothing to do to the project's"
    );

    assert!(
        actions(blocked).is_empty(),
        "no Install without its runtime"
    );

    let mut npm = server("vtsls");
    npm.offer = Some(InstallOffer {
        method: "npm".into(),
        what: "@vtsls/language-server".into(),
        version: "0.3.0".into(),
        from: "the npm registry, with your npm".into(),
        bytes: Some(45 * MB),
        approximate: true,
        runtime: Some("node >= 18".into()),
    });
    assert_eq!(
        confirm(&npm).unwrap(),
        "Install runs your npm to fetch @vtsls/language-server@0.3.0 from the npm registry, \
         about 45 MB, without running its install scripts."
    );

    // A Python server: pinned wheels into Coqo's own virtualenv (#628).
    let mut pip = server("basedpyright");
    pip.offer = Some(InstallOffer {
        method: "pip".into(),
        what: "basedpyright".into(),
        version: "1.40.2".into(),
        from: "PyPI".into(),
        bytes: Some(75 * MB),
        approximate: true,
        runtime: Some("python".into()),
    });
    assert_eq!(
        confirm(&pip).unwrap(),
        "Install runs your uv (or Python's pip) to fetch basedpyright 1.40.2 from PyPI, \
         about 75 MB, into a virtualenv of Coqo's own, each wheel checked against its \
         pinned SHA-256."
    );
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    _page: Entity<LanguageServersPage>,
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

impl Ui {
    fn open(list: ListResult) -> Self {
        let cx = TestAppContext::single();
        let (window, page) = cx.update(|cx| {
            coqo_ui::init(Appearance::Dark, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(1000.), px(1400.)),
                })),
                ..Default::default()
            };
            coqo_ui::open_window(options, cx, |window, cx| {
                cx.new(|cx| LanguageServersPage::new(window, cx))
            })
            .unwrap()
        });
        cx.update(|cx| page.update(cx, |p, cx| p.set_for_tests(list, cx)));
        Self {
            cx,
            window,
            _page: page,
        }
    }

    fn click(&mut self, id: &str) {
        self.cx.run_until_parked();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.click(name(id), cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    fn shows(&mut self, id: &str) -> bool {
        self.cx.run_until_parked();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(name(id)).is_some()
            })
            .unwrap()
    }
}

#[test]
fn the_page_renders_each_rows_state() {
    let mut list = board();
    // Coqo's runs because the user's expired (#817): the row says so.
    list.servers[2].note = Some("Your updatable at /opt/bin/x has expired; using Coqo's.".into());
    let mut ui = Ui::open(list);
    assert!(ui.shows("ls-note-updatable"));
    assert!(!ui.shows("ls-note-missing"));
    assert!(ui.shows("settings-language-servers"));
    // Not installed: the confirm line, then Install.
    assert!(ui.shows("ls-confirm-missing"));
    assert!(ui.shows("ls-install-missing"));
    assert!(!ui.shows("ls-badge-missing"));
    // Installing: a progress bar and Cancel, no Install.
    assert!(ui.shows("ls-progress-installing"));
    assert!(ui.shows("ls-cancel-installing"));
    assert!(!ui.shows("ls-install-installing"));
    // Coqo's, with a newer pin: Update, Roll back, Remove.
    // More than two actions: the first two are buttons, Remove is in the
    // `⋯` menu.
    for b in ["badge", "update", "rollback", "more", "confirm"] {
        assert!(ui.shows(&format!("ls-{b}-updatable")), "{b}");
    }
    assert!(!ui.shows("ls-remove-updatable"), "closed menu");
    ui.click("ls-more-updatable");
    assert!(ui.shows("ls-remove-updatable"), "in the menu");
    assert!(!ui.shows("ls-more-missing"), "one action, no menu");
    // Yours: shown as yours, nothing to install or remove.
    assert!(ui.shows("ls-badge-yours"));
    assert!(!ui.shows("ls-install-yours") && !ui.shows("ls-remove-yours"));
    // A missing runtime says so instead of offering Install.
    assert!(ui.shows("ls-blocked-blocked"));
    assert!(!ui.shows("ls-install-blocked"));
}

#[test]
fn past_two_actions_the_rest_go_in_a_menu() {
    assert_eq!(
        split_actions(vec!["update", "rollback", "remove"]),
        (vec!["update", "rollback"], vec!["remove"])
    );
    assert_eq!(
        split_actions(vec!["install", "remove"]),
        (vec!["install", "remove"], vec![])
    );
}

fn intellij_missing() -> ManagedServer {
    ManagedServer {
        offer: None,
        pinned: None,
        needs: Some(coqo_protocol::methods::intellisense::Needs {
            label: "Needs JetBrains' IntelliJ server (your license)".into(),
            url: "https://www.jetbrains.com/help/intellij-vscode/get_started_vs_code.html".into(),
        }),
        tried: vec![
            "setting lsp.intellij-server.command = ".into(),
            "intellij-server on PATH".into(),
            "VS Code extension JetBrains.intellij-server: ~/.vscode/extensions".into(),
        ],
        ..server("intellij-server")
    }
}

#[test]
fn a_server_you_bring_lists_where_coqo_looked_and_offers_choose() {
    let s = intellij_missing();
    assert_eq!(status(&s), "Not found");
    let text = searched(&s).unwrap();
    assert!(
        text.starts_with("Needs JetBrains' IntelliJ server"),
        "{text}"
    );
    for place in [
        "lsp.intellij-server.command",
        "on PATH",
        "VS Code extension",
    ] {
        assert!(text.contains(place), "{text}");
    }
    assert_eq!(actions(&s), ["choose"], "never Install");
    let mut ui = Ui::open(ListResult { servers: vec![s] });
    assert!(ui.shows("ls-searched-intellij-server"));
    assert!(ui.shows("ls-choose-intellij-server"));
    assert!(!ui.shows("ls-install-intellij-server"));
    // Found (yours): nothing to choose.
    let mut found = intellij_missing();
    found.in_use = Some(InUse {
        path: "/home/me/.vscode/extensions/x/server/bin/intellij-server".into(),
        source: CommandSource::Known,
        version: None,
    });
    assert!(searched(&found).is_none() && actions(&found).is_empty());
}

/// Board 8's rows, offscreen, dark and light (`#[ignore]`: needs a GPU).
/// `COQO_SHOT_DIR=docs/design/screenshots cargo test -p coqo --bin coqo
/// language_servers_screenshots -- --ignored`.
#[test]
#[ignore = "needs a GPU"]
fn language_servers_screenshots() {
    use coqo_ui::test::render_offscreen;
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut list = board();
    let names = [
        "Kotlin (JetBrains kotlin-lsp)",
        "Eclipse JDT Language Server",
        "Rust (rust-analyzer)",
        "Go (gopls)",
        "TypeScript (vtsls)",
    ];
    for (s, n) in list.servers.iter_mut().zip(names) {
        s.name = n.into();
    }
    let rust = &mut list.servers[2];
    rust.in_use = managed("2026-08-25");
    rust.installed = vec!["2026-06-02".into(), "2026-08-25".into()];
    rust.previous = Some("2026-06-02".into());
    rust.update = Some("2026-11-23".into());
    rust.offer = Some(InstallOffer {
        method: "archive".into(),
        what: "rust-analyzer-x86_64-unknown-linux-gnu.gz".into(),
        version: "2026-11-23".into(),
        from: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-11-23/rust-analyzer-x86_64-unknown-linux-gnu.gz".into(),
        bytes: Some(15_737_791),
        approximate: false,
        runtime: None,
    });
    list.servers[4].blocked =
        Some("TypeScript (vtsls) needs Node.js 18 or newer; none was found. Install Node.js (it comes with npm), then try again.".into());
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let shot = list.clone();
        let image = render_offscreen(appearance, size(900., 1000.), move |window, cx| {
            cx.new(|cx| {
                let mut page = LanguageServersPage::new(window, cx);
                page.list.value = Some(shot);
                page
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("language-servers-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

#[test]
fn the_page_follows_the_windows_workspace() {
    struct KeepAlive(#[allow(dead_code)] Entity<crate::workspace::Workspaces>);
    impl coqo_ui::gpui::Global for KeepAlive {}
    use crate::workspace::{Workspaces, WorkspacesEvent};
    use coqo_protocol::methods::workspace::{RootId, WorkspaceInfo, WorkspaceRoot};
    let info = |id: &str| WorkspaceInfo {
        id: WorkspaceId(id.into()),
        name: id.into(),
        roots: vec![WorkspaceRoot {
            id: RootId(0),
            name: id.into(),
            path: format!("/tmp/{id}"),
        }],
        created_at: 0,
        last_opened_at: 0,
        open: true,
        project: None,
        rail_position: None,
        home: false,
        color: None,
        icon: None,
    };
    let cx = TestAppContext::single();
    let (window, page) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        coqo_ui::open_window(WindowOptions::default(), cx, |window, cx| {
            let workspaces = cx.new(|cx| Workspaces::new(window, cx));
            // The window's registry holds it only weakly: keep it alive.
            cx.set_global(KeepAlive(workspaces));
            cx.new(|cx| LanguageServersPage::new(window, cx))
        })
        .unwrap()
    });
    let workspaces = cx.update(|cx| {
        cx.update_window(window, |_, window, cx| Workspaces::for_window(window, cx))
            .unwrap()
            .expect("the window's workspaces")
    });
    let switch = |id: &str| {
        cx.update(|cx| {
            workspaces.update(cx, |w, cx| {
                w.set_current_for_tests(info(id), cx);
                cx.emit(WorkspacesEvent::CurrentChanged);
            });
        });
        cx.update(|cx| page.read(cx).workspace().cloned())
    };
    assert_eq!(cx.update(|cx| page.read(cx).workspace().cloned()), None);
    assert_eq!(switch("w1"), Some(WorkspaceId("w1".into())));
    assert_eq!(switch("w2"), Some(WorkspaceId("w2".into())));
}
