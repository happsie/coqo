// SPDX-License-Identifier: Apache-2.0

//! Browse (#936) against a real in-process daemon whose `mods/search`
//! asks a fake GitHub on 127.0.0.1 (never the network): the list, its
//! details, the trust line, More, the debounce, an installed mark, the
//! rate-limit message with and without the sign-in hint, the empty text,
//! and **Install…** filling the git install dialog.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coqo_ui::{
    Appearance,
    gpui::{
        AnyWindowHandle, Bounds, ElementId, Entity, Point, WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};
use serde_json::json;

use super::*;
use crate::daemon::{self, DaemonConfig};
use crate::test_support::{Fixture, wait_until};

/// `(status, extra headers, body)` for a request path.
type Answer = Arc<dyn Fn(&str) -> (u16, Vec<(String, String)>, String) + Send + Sync>;

/// A fake GitHub on a thread: plain HTTP, one request per connection.
struct Fake {
    base: String,
    log: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn start(answer: Answer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let l = Arc::clone(&log);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buf = vec![0; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = head
                    .lines()
                    .next()
                    .and_then(|l| l.split(' ').nth(1))
                    .unwrap_or_default()
                    .to_owned();
                let (status, headers, body) = answer(&path);
                l.lock().unwrap().push(path);
                let mut out = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str("\r\n");
                let _ = stream.write_all(out.as_bytes());
                let _ = stream.write_all(body.as_bytes());
            }
        });
        Self { base, log }
    }

    fn paths(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

fn repo(name: &str, stars: u64, archived: bool) -> serde_json::Value {
    json!({
        "full_name": name,
        "description": format!("{name}: a mod."),
        "stargazers_count": stars,
        "pushed_at": "2026-11-26T09:30:00Z",
        "html_url": format!("https://github.com/{name}"),
        "default_branch": "main",
        "archived": archived,
    })
}

/// Page 1 has two repositories, page 2 one more, 3 in all.
fn pages() -> Answer {
    Arc::new(|path| {
        let items = if path.contains("page=2") {
            vec![repo("zed-example/coqo-last", 1, false)]
        } else {
            vec![
                repo("acme-example/coqo-deploys", 1234, false),
                repo("someone-example/old-notes", 3, true),
            ]
        };
        (
            200,
            Vec::new(),
            json!({ "total_count": 3, "items": items }).to_string(),
        )
    })
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    page: Entity<ModsPage>,
    #[allow(dead_code)]
    fixture: Fixture,
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

impl Ui {
    /// A page on a daemon whose GitHub is `fake`.
    fn open(fake: &Fake) -> Self {
        Self::open_with(Fixture::with_github_api(&fake.base), true)
    }

    fn open_with(fixture: Fixture, connected: bool) -> Self {
        let cx = TestAppContext::single();
        cx.executor().allow_parking();
        let paths = fixture.daemon.paths.clone();
        let (window, page) = cx.update(|cx| {
            coqo_ui::init(Appearance::Dark, cx);
            if connected {
                let mut config = DaemonConfig::at(paths);
                config.spawn = false;
                daemon::init(config, cx);
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(1000.), px(1000.)),
                })),
                ..Default::default()
            };
            coqo_ui::open_window(options, cx, |window, cx| {
                cx.new(|cx| ModsPage::new(window, cx))
            })
            .expect("open window")
        });
        let mut ui = Ui {
            cx,
            window,
            page,
            fixture,
        };
        if connected {
            ui.wait_until(|ui| assert!(ui.shows("settings-mods") && ui.list_loaded()));
        }
        ui
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.frame(|_, _| ());
        std::thread::sleep(Duration::from_millis(10));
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

    fn click(&mut self, id: &str) {
        let id = name(id);
        self.frame(|window, cx| window.click(id, cx));
    }

    fn list_loaded(&mut self) -> bool {
        self.cx.read(|cx| self.page.read(cx).list.value.is_some())
    }

    fn browse(&mut self) -> Option<Browse> {
        self.cx.read(|cx| self.page.read(cx).browse().cloned())
    }

    fn type_text(&mut self, text: &str) {
        let (page, text) = (self.page.clone(), text.to_owned());
        self.cx
            .update_window(self.window, |_, window, cx| {
                page.update(cx, |p, cx| p.set_browse_text(&text, window, cx))
            })
            .unwrap();
    }

    /// Open Browse and wait for the first answer.
    fn open_browse(&mut self) {
        self.click("mod-browse-open");
        self.wait_until(|ui| {
            let b = ui.browse().expect("Browse is open");
            assert!(b.searched && !b.loading);
        });
    }
}

#[test]
fn browse_lists_the_repositories_with_their_details_and_the_trust_line() {
    let fake = Fake::start(pages());
    // One of them is installed already (the lock is read per search).
    let mut ui = Ui::open(&fake);
    write_lock(&ui, "git@github.com:Acme-Example/coqo-deploys.git");
    assert!(!ui.shows("mod-browse"), "closed until Browse is clicked");
    ui.open_browse();

    assert!(ui.shows("mod-browse") && ui.shows("mod-browse-field"));
    assert!(ui.shows("mod-browse-trust"), "the trust line is shown");
    assert!(!ui.shows("mod-empty"), "the installed list is replaced");
    for id in ["row", "name", "description", "stars", "pushed"] {
        assert!(
            ui.shows(&format!("browse-{id}-acme-example/coqo-deploys")),
            "{id}"
        );
    }
    assert!(ui.shows("browse-open-acme-example/coqo-deploys"));
    assert!(
        !ui.shows("browse-install-acme-example/coqo-deploys"),
        "an installed result has no Install…"
    );
    assert!(ui.shows("browse-install-someone-example/old-notes"));
    assert!(
        ui.shows("browse-installed-acme-example/coqo-deploys"),
        "installed from the same remote"
    );
    assert!(!ui.shows("browse-archived-acme-example/coqo-deploys"));
    assert!(ui.shows("browse-archived-someone-example/old-notes"));
    assert!(!ui.shows("browse-installed-someone-example/old-notes"));
    let b = ui.browse().unwrap();
    assert_eq!(b.hits.len(), 2);
    assert_eq!(b.hits[0].stars, 1234);
    assert_eq!(b.total, 3);
    assert!(!b.authenticated);
    assert_eq!(
        b.hits[0].installed.as_ref().map(|i| i.id.as_str()),
        Some("acme.deploys")
    );

    // The request is the topic alone.
    let paths = fake.paths();
    assert_eq!(paths.len(), 1);
    assert!(
        paths[0].starts_with("/search/repositories?q=topic%3Acoqo-mods&sort=stars"),
        "{}",
        paths[0]
    );

    // More: the next page, appended.
    assert!(ui.shows("mod-browse-more"));
    ui.click("mod-browse-more");
    ui.wait_until(|ui| assert_eq!(ui.browse().unwrap().hits.len(), 3));
    assert!(ui.shows("browse-row-zed-example/coqo-last"));
    assert!(!ui.shows("mod-browse-more"), "everything is listed");
    assert!(fake.paths()[1].contains("page=2"));

    // Close: the installed mods are back.
    ui.click("mod-browse-close");
    ui.wait_until(|ui| assert!(ui.browse().is_none() && ui.shows("mod-empty")));
}

fn write_lock(ui: &Ui, url: &str) {
    use coqo_mods::lock::{GitPin, Lock, LockSource, LockedMod};
    let mut lock = Lock::default();
    lock.mods.push(LockedMod::new(
        "acme.deploys",
        LockSource::Git(GitPin {
            url: url.into(),
            track: "main".into(),
            subdir: None,
            commit: "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
            committed_at: "2026-11-30T10:00:00Z".into(),
            repository_id: None,
        }),
    ));
    let path = Lock::path_in(&ui.fixture.tmp.path().join("data"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    lock.save(&path).unwrap();
}

#[test]
fn typing_searches_400_ms_after_the_last_keystroke() {
    let fake = Fake::start(pages());
    let mut ui = Ui::open(&fake);
    ui.open_browse();
    assert_eq!(fake.paths().len(), 1);

    ui.type_text("deploy");
    ui.type_text("deploys user:acme");
    ui.settle();
    assert_eq!(fake.paths().len(), 1, "nothing is sent while typing");
    ui.cx.executor().advance_clock(Duration::from_millis(399));
    ui.settle();
    assert_eq!(fake.paths().len(), 1, "not yet");
    ui.cx.executor().advance_clock(Duration::from_millis(2));
    ui.wait_until(|ui| {
        assert_eq!(fake.paths().len(), 2);
        let b = ui.browse().unwrap();
        assert!(!b.loading && b.text == "deploys user:acme");
    });
    assert!(
        fake.paths()[1]
            .starts_with("/search/repositories?q=topic%3Acoqo-mods%20deploys%20user%3Aacme&"),
        "{}",
        fake.paths()[1]
    );
}

#[test]
fn a_rate_limit_says_when_and_hints_at_signing_in_only_when_anonymous() {
    let fake = Fake::start(Arc::new(|_| {
        let reset = coqo_mods_now_secs() + 40;
        (
            403,
            vec![
                ("x-ratelimit-limit".into(), "10".into()),
                ("x-ratelimit-remaining".into(), "0".into()),
                ("x-ratelimit-reset".into(), reset.to_string()),
            ],
            json!({ "message": "API rate limit exceeded" }).to_string(),
        )
    }));
    let mut ui = Ui::open(&fake);
    ui.open_browse();
    assert!(ui.shows("mod-browse-limit"));
    assert!(!ui.shows("mod-browse-error"), "never an error");
    assert!(!ui.shows("mod-browse-empty"));
    let b = ui.browse().unwrap();
    assert!(b.rate_limited.is_some() && !b.authenticated);
    let text = rate_limit_text(b.rate_limited.unwrap(), crate::alerts::now_ms(), false);
    assert!(
        text.starts_with("GitHub's search limit was reached. Try again in ")
            && text.ends_with("s. Signing in to GitHub in Code hosts raises the limit."),
        "{text}"
    );
}

fn coqo_mods_now_secs() -> i64 {
    crate::alerts::now_ms() / 1000
}

#[test]
fn the_sign_in_hint_is_left_out_when_signed_in() {
    let signed_in = rate_limit_text(1_040_000, 1_000_000, true);
    assert_eq!(
        signed_in,
        "GitHub's search limit was reached. Try again in 40 s."
    );
    let anonymous = rate_limit_text(1_040_000, 1_000_000, false);
    assert_eq!(
        anonymous,
        "GitHub's search limit was reached. Try again in 40 s. Signing in to GitHub in Code hosts raises the limit."
    );
    assert!(rate_limit_text(1_000_000 + 300_000, 1_000_000, true).contains("5 min"));
}

#[test]
fn no_match_says_so() {
    let fake = Fake::start(Arc::new(|_| {
        (
            200,
            Vec::new(),
            json!({ "total_count": 0, "items": [] }).to_string(),
        )
    }));
    let mut ui = Ui::open(&fake);
    ui.open_browse();
    assert!(ui.shows("mod-browse-empty"));
    assert!(!ui.shows("mod-browse-more"));
}

#[test]
fn a_failing_search_is_shown_in_the_list() {
    let fake = Fake::start(Arc::new(|_| {
        (
            422,
            Vec::new(),
            json!({ "message": "Validation Failed" }).to_string(),
        )
    }));
    let mut ui = Ui::open(&fake);
    ui.open_browse();
    assert!(ui.shows("mod-browse-error"));
    assert!(!ui.shows("mod-browse-empty"));
}

#[test]
fn install_fills_the_git_dialog_with_owner_and_repo_and_checks_it() {
    // No daemon: the check has nowhere to go (it would fetch from GitHub),
    // and says so in the dialog.
    let mut ui = Ui::open_with(Fixture::new(), false);
    let list = Browse {
        hits: vec![ModSearchHit {
            full_name: "acme-example/coqo-deploys".into(),
            description: Some("Deploys.".into()),
            stars: 12,
            pushed_at: Some("2026-11-26T09:30:00Z".into()),
            html_url: "https://github.com/acme-example/coqo-deploys".into(),
            default_branch: "main".into(),
            archived: false,
            installed: None,
        }],
        total: 1,
        pages: 1,
        searched: true,
        ..Browse::default()
    };
    let page = ui.page.clone();
    ui.cx.update(|cx| {
        page.update(cx, |p, cx| {
            p.browse = Some(list);
            cx.notify();
        })
    });
    assert!(ui.shows("browse-install-acme-example/coqo-deploys"));
    ui.click("browse-install-acme-example/coqo-deploys");
    ui.wait_until(|ui| assert!(ui.shows("mod-git")));
    let text = ui.cx.read(|cx| page.read(cx).git_source.read(cx).text(cx));
    assert_eq!(text, "acme-example/coqo-deploys");
    // It was checked, as Check does.
    let notice = ui.cx.read(|cx| page.read(cx).notice.clone());
    assert!(notice.is_some(), "the check wanted a daemon: {notice:?}");
}

#[test]
fn the_row_text_helpers() {
    // 2026-11-26T09:30:00Z is 1_795_685_400 s.
    let then = rfc3339_ms("2026-11-26T09:30:00Z").unwrap();
    assert_eq!(then, 1_795_685_400_000);
    assert_eq!(rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(rfc3339_ms("nope"), None);
    let day = 86_400_000;
    assert_eq!(
        pushed_text("2026-11-26T09:30:00Z", then + 3 * day).unwrap(),
        "pushed 3 days ago"
    );
    assert_eq!(
        pushed_text("2026-11-26T09:30:00Z", then + day).unwrap(),
        "pushed 1 day ago"
    );
    assert_eq!(
        pushed_text("2026-11-26T09:30:00Z", then + 5 * 3_600_000).unwrap(),
        "pushed 5 hours ago"
    );
    assert_eq!(
        pushed_text("2026-11-26T09:30:00Z", then + 400 * day).unwrap(),
        "pushed 1 year ago"
    );
    assert_eq!(stars_text(999), "999");
    assert_eq!(stars_text(1234), "1.2k");
}

/// Browse, offscreen, dark and light (`#[ignore]`: needs a GPU).
/// `COQO_SHOT_DIR=docs/design/screenshots cargo test -p coqo --bin coqo
/// browse_screenshots -- --ignored`.
#[test]
#[ignore = "needs a GPU"]
fn browse_screenshots() {
    use coqo_ui::test::render_offscreen;
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let hit =
        |name: &str, desc: &str, stars, pushed: &str, archived, installed: bool| ModSearchHit {
            full_name: name.into(),
            description: Some(desc.into()),
            stars,
            pushed_at: Some(pushed.into()),
            html_url: format!("https://github.com/{name}"),
            default_branch: "main".into(),
            archived,
            installed: installed.then(|| coqo_protocol::methods::mods::ModSearchInstalled {
                id: "acme.deploys".into(),
                commit: "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
            }),
        };
    let recent = coqo_mods::rfc3339(std::time::SystemTime::now() - Duration::from_secs(3 * 86_400));
    let browse = Browse {
        hits: vec![
            hit(
                "acme/coqo-deploys",
                "Deploy status and a rollback button beside the chat.",
                1234,
                &recent,
                false,
                true,
            ),
            hit(
                "tickets-example/coqo-tickets",
                "Link tickets to the files they touch.",
                312,
                &recent,
                false,
                false,
            ),
            hit(
                "someone/coqo-timer",
                "A pomodoro timer in the status bar.",
                41,
                "2025-02-01T00:00:00Z",
                false,
                false,
            ),
            hit(
                "old/coqo-notes",
                "Scratch notes per workspace.",
                3,
                "2024-05-01T00:00:00Z",
                true,
                false,
            ),
        ],
        total: 61,
        pages: 1,
        searched: true,
        ..Browse::default()
    };
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for (what, limited) in [("", false), ("-limit", true)] {
            let mut browse = browse.clone();
            if limited {
                browse.hits.clear();
                browse.total = 0;
                browse.rate_limited = Some(crate::alerts::now_ms() + 40_000);
            }
            let image = render_offscreen(appearance, size(1000., 520.), move |window, cx| {
                cx.new(|cx| {
                    let mut page = ModsPage::new(window, cx);
                    page.list.value = Some(ModsList::default());
                    page.browse = Some(browse);
                    page
                })
            })
            .expect("offscreen render");
            let path = dir.join(format!("mods-browse{what}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}
