// SPDX-License-Identifier: Apache-2.0

//! The Code hosts page against a real in-process daemon (memory keychain,
//! no gh) and a mock GitHub Enterprise Server: adding a host, pasting a
//! token, the login it shows, a missing scope, and signing out.

use std::time::{Duration, Instant};

use coqo_host_auth::testing::MockGitHub;
use coqo_protocol::methods::codehosts::{GhState, HostStatus, TokenOrigin};
use coqo_ui::{
    Appearance,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::CodeHostsPage;
use crate::daemon::{self, DaemonConfig};
use crate::test_support::{Fixture, TIMEOUT};

const TOKEN: &str = "ghp_uiTestToken9b2d7c41e0";

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    page: Entity<CodeHostsPage>,
    mock: MockGitHub,
    _fixture: Fixture,
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

fn open_ui() -> Ui {
    let fixture = Fixture::new();
    let mock = fixture.daemon.runtime.block_on(MockGitHub::start());
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let paths = fixture.daemon.paths.clone();
    let (window, page) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(paths);
        config.spawn = false;
        daemon::init(config, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1000.), px(900.)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            cx.new(|cx| CodeHostsPage::new(window, cx))
        })
        .expect("open window")
    });
    let mut ui = Ui {
        cx,
        window,
        page,
        mock,
        _fixture: fixture,
    };
    ui.wait_for("the hosts", |ui| !ui.hosts().is_empty());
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

    fn click(&mut self, id: &str) {
        let id = name(id);
        self.frame(|window, cx| window.click(id, cx));
    }

    fn shows(&mut self, id: &str) -> bool {
        let id = name(id);
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn hosts(&mut self) -> Vec<HostStatus> {
        self.cx.read(|cx| self.page.read(cx).hosts().to_vec())
    }

    fn host(&mut self, host: &str) -> Option<HostStatus> {
        self.hosts().into_iter().find(|h| h.host == host)
    }
}

#[test]
fn a_host_is_added_signed_in_with_a_pasted_token_and_signed_out() {
    let mut ui = open_ui();

    // github.com is always there. This daemon has no gh and no OAuth app,
    // so pasting a token is the way in.
    let github = ui.host("github.com").unwrap();
    assert_eq!(github.origin, None);
    assert_eq!(github.gh, GhState::Missing);
    assert!(ui.shows("ch-user-github.com"));
    // Where the token comes from is the host's tooltip, not a second line.
    assert!(ui.shows("ch-source-github.com"));
    assert_eq!(
        super::source_text(&github),
        "No token · gh is not installed"
    );
    assert!(ui.shows("ch-paste-github.com"));
    assert!(!ui.shows("ch-sign-in-github.com"));
    assert!(!ui.shows("ch-use-gh-github.com"));
    assert!(!ui.shows("ch-sign-out-github.com"));
    assert!(!ui.shows("ch-remove-github.com"), "github.com stays");

    // Add the mock GitHub Enterprise Server.
    let (address, host) = (ui.mock.address().to_owned(), ui.mock.host().to_owned());
    ui.mock.user(TOKEN, "octo-ui", Some("repo"));
    ui.click("ch-add");
    ui.wait_for("the add form", |ui| ui.shows("ch-add-form"));
    assert!(ui.shows("ch-provider-github"));
    let (page, window) = (ui.page.clone(), ui.window);
    ui.cx
        .update_window(window, |_, window, cx| {
            let field = page.read(cx).address.clone();
            field.update(cx, |f, cx| f.set_text(address.clone(), window, cx));
        })
        .unwrap();
    ui.click("ch-add-save");
    ui.wait_for("the new host", |ui| ui.shows(&format!("ch-host-{host}")));
    assert!(!ui.shows("ch-add-form"));

    // Paste a token: checked with the host, kept, the field emptied.
    ui.click(&format!("ch-paste-{host}"));
    ui.wait_for("the token field", |ui| {
        ui.shows(&format!("ch-token-{host}"))
    });
    ui.cx
        .update_window(window, |_, window, cx| {
            let field = page.read(cx).token.clone();
            field.update(cx, |f, cx| f.set_text(TOKEN, window, cx));
        })
        .unwrap();
    ui.click(&format!("ch-save-token-{host}"));
    ui.wait_for("the login", |ui| {
        ui.host(&host).and_then(|h| h.user).as_deref() == Some("octo-ui")
    });
    assert!(ui.cx.read(|cx| page.read(cx).token.read(cx).is_empty(cx)));
    assert!(!ui.shows(&format!("ch-paste-form-{host}")));
    let status = ui.host(&host).unwrap();
    assert_eq!(status.origin, Some(TokenOrigin::Keychain));
    // Only `repo`: the page says read:org is missing.
    assert_eq!(status.missing_scopes, ["read:org"]);
    assert!(ui.shows(&format!("ch-scopes-{host}")));

    // With a problem the main button is Paste token; Sign out and Remove are
    // in the `⋯` menu.
    assert!(ui.shows(&format!("ch-paste-{host}")));
    assert!(!ui.shows(&format!("ch-sign-out-{host}")), "menu is closed");
    assert_eq!(super::main_action(&status), Some("paste"));
    assert_eq!(
        super::host_actions(&status),
        ["paste", "sign-out", "remove"]
    );

    // Sign out: Coqo's token is gone.
    ui.click(&format!("ch-more-{host}"));
    ui.wait_for("the menu", |ui| ui.shows(&format!("ch-sign-out-{host}")));
    ui.click(&format!("ch-sign-out-{host}"));
    ui.wait_for("signed out", |ui| {
        ui.host(&host).is_some_and(|h| h.origin.is_none())
    });
    assert!(!ui.shows(&format!("ch-sign-out-{host}")));

    // And the host can go.
    ui.click(&format!("ch-more-{host}"));
    ui.wait_for("the menu", |ui| ui.shows(&format!("ch-remove-{host}")));
    ui.click(&format!("ch-remove-{host}"));
    ui.wait_for("the host removed", |ui| ui.host(&host).is_none());
}

fn status(origin: Option<TokenOrigin>, user: Option<&str>, device_flow: bool) -> HostStatus {
    HostStatus {
        provider: "github".into(),
        provider_name: "GitHub".into(),
        host: "github.com".into(),
        origin,
        user: user.map(Into::into),
        gh: GhState::LoggedIn,
        device_flow,
        removable: false,
        web_url: String::new(),
        api_url: String::new(),
        scopes: None,
        missing_scopes: vec![],
        problem: None,
        use_gh: false,
        sign_in: None,
        sign_in_error: None,
    }
}

#[test]
fn the_main_action_is_what_the_hosts_state_calls_for() {
    // Signed out: the best way in.
    assert_eq!(
        super::main_action(&status(None, None, true)),
        Some("sign-in")
    );
    assert_eq!(
        super::main_action(&status(None, None, false)),
        Some("use-gh")
    );
    // Signed in and healthy: no button, only the menu.
    let ok = status(Some(TokenOrigin::Keychain), Some("ana"), true);
    assert_eq!(super::main_action(&ok), None);
    // A token that lacks a scope: paste a new one.
    let mut scopes = ok.clone();
    scopes.missing_scopes = vec!["read:org".into()];
    assert_eq!(super::main_action(&scopes), Some("paste"));
}

/// The hosts offscreen, dark and light (`#[ignore]`: needs a GPU).
/// `COQO_SHOT_DIR=docs/design/screenshots cargo test -p coqo --bin coqo
/// code_hosts_screenshots -- --ignored`.
#[test]
#[ignore = "needs a GPU"]
fn code_hosts_screenshots() {
    use coqo_protocol::methods::codehosts::{CodeHostsList, ProviderInfo};
    use coqo_ui::test::render_offscreen;
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut healthy = status(Some(TokenOrigin::Keychain), Some("ana"), false);
    healthy.host = "github.com".into();
    let mut out = status(None, None, true);
    out.host = "ghe.acme.example".into();
    out.provider_name = "GitHub Enterprise Server".into();
    out.removable = true;
    let mut broken = status(Some(TokenOrigin::Keychain), Some("ana"), false);
    broken.host = "ghe.other.example".into();
    broken.provider_name = "GitHub Enterprise Server".into();
    broken.removable = true;
    broken.missing_scopes = vec!["read:org".into()];
    let list = CodeHostsList {
        providers: vec![ProviderInfo {
            id: "github".into(),
            name: "GitHub".into(),
            add_host_label: "GitHub Enterprise Server address".into(),
        }],
        hosts: vec![healthy, out, broken],
    };
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let shot = list.clone();
        let image = render_offscreen(appearance, size(900., 520.), move |window, cx| {
            cx.new(|cx| {
                let mut page = CodeHostsPage::new(window, cx);
                page.list.value = Some(shot);
                page.more = Some("github/ghe.other.example".into());
                page
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("code-hosts-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}
