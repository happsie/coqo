// SPDX-License-Identifier: Apache-2.0

//! The Mods page against a real in-process daemon (#929): a local folder
//! added, the consent dialog and the hash "Turn on" sends, a manifest that
//! changed under the dialog, the switch, `needs_consent`, Remove with and
//! without the data, and a failed manifest's problems.

use coqo_protocol::methods::codes::MOD_CONSENT_MISMATCH;
use coqo_protocol::methods::mods::{
    self as mm, EnableParams, GitSource, ModInfo, ModProblem, ModsList,
};
use coqo_ui::{
    Appearance,
    gpui::{
        AnyWindowHandle, App, Bounds, ElementId, Entity, Point, Window, WindowBounds,
        WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::*;
use crate::daemon::{self, DaemonConfig};
use crate::test_support::{Fixture, wait_until, write};

const MANIFEST: &str = r#"
api = 1
id = "me.scratchpad"
name = "Scratchpad"
version = "0.1.0"
description = "Notes beside the code."
run = ["node", "main.js"]

[permissions]
coqo = ["workspace.read", "workspace.write"]
network = ["notes.example"]
processes = ["git"]

[[tabs]]
id = "notes"
title = "Notes"

[[tools]]
name = "list_notes"
description = "List the notes."
input_schema = { type = "object" }
"#;

fn consent(coqo: &[&str]) -> ModConsent {
    ModConsent {
        run: vec!["node".into(), "main.js".into()],
        folder: "/home/me/code/x".into(),
        coqo: coqo.iter().map(|s| s.to_string()).collect(),
        network: vec!["tickets.acme.example".into()],
        processes: vec!["git".into()],
        files: vec!["~/.notes".into()],
        tools: vec![],
        consent_sha256: "abc".into(),
        granted: true,
    }
}

#[test]
fn the_permissions_chip_counts_and_its_tooltip_lists_every_permission_grouped() {
    let list = chips(&consent(&[
        "git.read",
        "alerts.raise",
        "workspace.read",
        "edits.propose",
    ]));
    assert_eq!(permissions_label(&list), "7 permissions");
    assert_eq!(permissions_label(&list[..1]), "1 permission");
    let tip = permissions_tip(&list);
    let at = |needle: &str| {
        tip.find(needle)
            .unwrap_or_else(|| panic!("{needle} in {tip}"))
    };
    assert!(at("Can change") < at("Can read") && at("Can read") < at("Declared by the mod"));
    for c in &list {
        assert!(
            tip.contains(&c.label) && tip.contains(&c.tip),
            "{}",
            c.label
        );
    }
}

#[test]
fn the_names_tooltip_holds_the_description_and_the_source() {
    let mut m = git_mod(Some(found(Some(12))));
    m.description = Some("Deploys beside the code.".into());
    let tip = name_tip(&m);
    assert!(tip.starts_with("Deploys beside the code.\n"), "{tip}");
    assert!(tip.contains("12 commits behind main"), "{tip}");
    m.description = None;
    assert!(!name_tip(&m).contains("Deploys beside"));
    let mut up = found(None);
    up.problem = Some("no network".into());
    m.upstream = Some(up);
    assert!(name_tip(&m).contains("Couldn't check upstream: no network"));
}

#[test]
fn chips_list_what_it_can_change_first_then_what_it_reads_then_what_it_says() {
    let chips = chips(&consent(&[
        "git.read",
        "alerts.raise",
        "workspace.read",
        "edits.propose",
    ]));
    let labels: Vec<_> = chips.iter().map(|c| (c.label.as_str(), c.tone)).collect();
    assert_eq!(
        labels,
        [
            ("alerts", Tone::Write),
            ("propose changes", Tone::Write),
            ("git", Tone::Read),
            ("workspace files", Tone::Read),
            ("network: tickets.acme.example", Tone::Declared),
            ("starts processes", Tone::Declared),
            ("files: ~/.notes", Tone::Declared),
        ]
    );
    assert!(
        chips[5].tip.contains("git"),
        "the programs are in the tooltip"
    );
    assert!(chips[6].tip.contains("Declared"));
}

#[test]
fn source_and_run_lines_say_where_and_what() {
    let local = ModSource::Local(LocalSource {
        path: "/srv/x".into(),
    });
    assert_eq!(source_line(&local, None, None), "local, unpinned · /srv/x");
    let git = ModSource::Git(GitSource {
        url: "https://github.com/acme/coqo-deploys.git".into(),
        reference: None,
        subdir: None,
    });
    let pin = ModPin {
        commit: "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
        committed_at: "2026-11-30T10:00:00Z".into(),
        subject: Some("Add the deploy list".into()),
    };
    // The year shows only when it isn't this one.
    assert!(
        source_line(&git, Some(&pin), None)
            .starts_with("github.com/acme/coqo-deploys · a1b2c3d · 30 Nov"),
        "{}",
        source_line(&git, Some(&pin), None)
    );
    assert!(commit_line(&pin).starts_with("a1b2c3d · 30 Nov"));
    assert!(commit_line(&pin).ends_with(" · Add the deploy list"));
    assert_eq!(
        short_date("1999-01-02T00:00:00Z").as_deref(),
        Some("2 Jan 1999")
    );
    assert_eq!(short_date("yesterday"), None);
    assert_eq!(
        run_line(&["node".into(), "my main.js".into(), "--x".into()]),
        "node \"my main.js\" --x"
    );
}

/// #1023: the consent dialog's command can't be made to read as something
/// else: a `"` in an argument is escaped, so it can't close the quotes and
/// show one argument as two; bidi, control and invisible characters (the
/// manifest refuses them, so this is the second line) are shown as escapes.
#[test]
fn the_run_line_escapes_what_could_misread() {
    let line = |run: &[&str]| run_line(&run.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
    assert_eq!(line(&["node", "main.js"]), "node main.js");
    assert_eq!(line(&["uv", "run", ""]), "uv run \"\"");
    // One argument, not `a` and `b --evil`.
    assert_eq!(
        line(&["node", "a\" \"b --evil"]),
        "node \"a\\\" \\\"b --evil\""
    );
    assert_eq!(line(&["node", "--name=\"x\""]), "node \"--name=\\\"x\\\"\"");
    assert_eq!(line(&["node", "it's"]), "node \"it's\"");
    assert_eq!(line(&["C:\\dir\\a b"]), "\"C:\\\\dir\\\\a b\"");
    assert_eq!(
        line(&["node", "\u{202e}sj.niam"]),
        "node \"\\u{202e}sj.niam\""
    );
    assert_eq!(line(&["node", "a\nb"]), "node \"a\\u{a}b\"");
    assert_eq!(
        line(&["node", "ma\u{200b}in.js"]),
        "node \"ma\\u{200b}in.js\""
    );
}

#[test]
fn git_sources_parse_from_the_shorthand_and_urls() {
    let src = |url: &str, r: Option<&str>, sub: Option<&str>| GitSource {
        url: url.into(),
        reference: r.map(str::to_owned),
        subdir: sub.map(str::to_owned),
    };
    let gh = "https://github.com/acme/coqo-deploys.git";
    for (text, want) in [
        ("acme/coqo-deploys", src(gh, None, None)),
        ("acme/coqo-deploys@v1.2.0", src(gh, Some("v1.2.0"), None)),
        ("acme/coqo-deploys#mod", src(gh, None, Some("mod"))),
        (
            "acme/coqo-deploys@main#mods/deploys",
            src(gh, Some("main"), Some("mods/deploys")),
        ),
        ("https://github.com/acme/coqo-deploys", src(gh, None, None)),
        (
            "https://github.com/acme/coqo-deploys.git",
            src(gh, None, None),
        ),
        ("github.com/acme/coqo-deploys/", src(gh, None, None)),
        (
            "https://github.com/acme/coqo-deploys/tree/main/mods/deploys",
            src(gh, Some("main"), Some("mods/deploys")),
        ),
        (
            "https://github.com/acme/coqo-deploys/tree/v1",
            src(gh, Some("v1"), None),
        ),
        (
            "git@gitlab.com:acme/m.git",
            src("git@gitlab.com:acme/m.git", None, None),
        ),
        (
            "ssh://git@example.com/acme/m.git",
            src("ssh://git@example.com/acme/m.git", None, None),
        ),
        ("file:///srv/m.git", src("file:///srv/m.git", None, None)),
    ] {
        assert_eq!(parse_git_source(text, "", ""), Ok(want), "{text}");
    }
    // The ref and folder fields win when filled.
    assert_eq!(
        parse_git_source("https://git.example.com/m.git", " feature/x ", "/mod/"),
        Ok(src(
            "https://git.example.com/m.git",
            Some("feature/x"),
            Some("mod")
        ))
    );
    assert_eq!(
        parse_git_source("acme/m@v1#a", "v2", ""),
        Ok(src("https://github.com/acme/m.git", Some("v2"), Some("a")))
    );
    for bad in [
        "",
        "  ",
        "acme",
        "https://github.com/acme",
        "a/b/c",
        "https://github.com/acme/m/blob/main/x",
    ] {
        assert!(parse_git_source(bad, "", "").is_err(), "{bad:?}");
    }
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    page: Entity<ModsPage>,
    fixture: Fixture,
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

impl Ui {
    fn open() -> Self {
        let fixture = Fixture::new();
        let cx = TestAppContext::single();
        cx.executor().allow_parking();
        let paths = fixture.daemon.paths.clone();
        let (window, page) = cx.update(|cx| {
            coqo_ui::init(Appearance::Dark, cx);
            let mut config = DaemonConfig::at(paths);
            config.spawn = false;
            daemon::init(config, cx);
            crate::settings::init(cx);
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
        ui.wait_until(|ui| assert!(ui.shows("settings-mods") && ui.page_list_loaded()));
        ui
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.frame(|_, _| ());
        std::thread::sleep(std::time::Duration::from_millis(10));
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

    fn page_list_loaded(&mut self) -> bool {
        self.cx.read(|cx| self.page.read(cx).list.value.is_some())
    }

    fn mods(&mut self) -> Vec<ModInfo> {
        self.cx.read(|cx| self.page.read(cx).mods().to_vec())
    }

    fn update_dialog(&mut self) -> Option<update::UpdateDialog> {
        self.cx
            .read(|cx| self.page.read(cx).update_dialog().cloned())
    }

    fn dialog(&mut self) -> Option<Dialog> {
        self.cx.read(|cx| self.page.read(cx).dialog().cloned())
    }

    /// The folder of the mod, with `manifest`.
    fn folder(&self, manifest: &str) -> String {
        let dir = self.fixture.tmp.path().join("mods").join("scratchpad");
        write(&dir, "coqo-mod.toml", manifest);
        std::fs::canonicalize(dir).unwrap().display().to_string()
    }

    fn add(&mut self, path: &str) {
        let path = path.to_owned();
        self.cx.update(|cx| {
            self.page.update(cx, |page, cx| page.add_local(path, cx));
        });
    }

    fn git_form(&mut self) -> Option<GitForm> {
        self.cx.read(|cx| self.page.read(cx).git_form().cloned())
    }

    fn fill_git(&mut self, source: &str, reference: &str, folder: &str) {
        let page = self.page.clone();
        let (source, reference, folder) =
            (source.to_owned(), reference.to_owned(), folder.to_owned());
        self.cx
            .update_window(self.window, |_, window, cx| {
                page.update(cx, |page, cx| {
                    page.set_git_fields(&source, &reference, &folder, window, cx)
                })
            })
            .unwrap();
    }

    /// A bare repository with the mod at `mods/notes`; its `file://` URL
    /// and the commit.
    fn repository(&self) -> (String, String) {
        use coqo_git::testing::{Fixture as Repo, bare};
        let work = Repo::init(&self.fixture.tmp.path().join("mod-work"));
        let remote = bare(&self.fixture.tmp.path().join("mod-remote.git"));
        work.write("mods/notes/coqo-mod.toml", MANIFEST);
        work.write("mods/notes/main.js", "// notes\n");
        let commit = work.commit_all("Notes beside the code");
        work.git(&["push", "-q", remote.to_str().unwrap(), "main"]);
        (format!("file://{}", remote.display()), commit)
    }

    fn mod_state(&mut self) -> Option<ModState> {
        self.mods().first().map(|m| m.state)
    }

    /// Add the folder, and turn the mod on through the dialog.
    fn install(&mut self, manifest: &str) -> String {
        let folder = self.folder(manifest);
        self.add(&folder);
        self.wait_until(|ui| assert!(ui.dialog().is_some() && ui.shows("mod-consent")));
        self.click("mod-consent-turn-on");
        self.wait_until(|ui| {
            assert!(ui.dialog().is_none());
            assert_eq!(ui.mods().len(), 1);
            assert!(ui.shows("mod-card-me.scratchpad"));
        });
        folder
    }
}

#[test]
fn a_local_folder_is_added_through_the_consent_dialog() {
    let mut ui = Ui::open();
    assert!(ui.shows("mod-empty"));
    ui.click("mod-install");
    ui.wait_until(|ui| assert!(ui.shows("mod-install-menu")));
    assert!(ui.shows("mod-install-git") && ui.shows("mod-install-local"));

    let folder = ui.folder(MANIFEST);
    ui.add(&folder);
    ui.wait_until(|ui| assert!(ui.shows("mod-consent")));
    let dialog = ui.dialog().unwrap();
    assert_eq!(dialog.name, "Scratchpad");
    assert_eq!(dialog.consent.run, ["node", "main.js"]);
    assert!(!ui.shows("mod-install-menu"), "the menu closed");
    assert!(ui.shows("mod-consent-run"));
    assert!(ui.shows("mod-consent-warning"));
    assert!(
        ui.shows("mod-consent-chip-workspace.write"),
        "it can change"
    );
    assert!(ui.shows("mod-consent-chip-workspace.read"), "it can read");
    assert!(ui.shows("mod-consent-chip-network:notes.example"));
    assert!(ui.shows("mod-consent-tool-list_notes"));
    assert!(ui.mods().is_empty(), "nothing is installed before Turn on");

    // Turn on installs it with the hash the dialog showed.
    let sha = dialog.consent.consent_sha256.clone();
    ui.click("mod-consent-turn-on");
    ui.wait_until(|ui| {
        assert!(ui.dialog().is_none());
        let mods = ui.mods();
        assert_eq!(mods.len(), 1);
        assert_ne!(mods[0].state, ModState::Off);
        let consent = mods[0].consent.as_ref().unwrap();
        assert!(consent.granted);
        assert_eq!(consent.consent_sha256, sha);
    });
    // The card.
    for id in ["card", "badge", "switch", "chips", "more"] {
        assert!(ui.shows(&format!("mod-{id}-me.scratchpad")), "{id}");
    }
    // One chip with the count, in sand: it can change files.
    let installed = ui.mods();
    let chips = chips(installed[0].consent.as_ref().unwrap());
    assert!(!chips.is_empty());
    assert!(permissions_tip(&chips).contains("Can change"));
    assert!(!ui.shows("mod-chip-me.scratchpad-workspace.write"));
    assert!(!ui.shows("mod-review-me.scratchpad"));
}

#[test]
fn a_git_repository_is_checked_and_installed_at_its_commit() {
    let mut ui = Ui::open();
    let (url, commit) = ui.repository();
    ui.click("mod-install");
    ui.wait_until(|ui| assert!(ui.shows("mod-install-menu")));
    ui.click("mod-install-git");
    ui.wait_until(|ui| assert!(ui.shows("mod-git") && ui.git_form().is_some()));
    assert!(!ui.shows("mod-install-menu"), "the menu closed");
    assert!(ui.shows("mod-git-source") && ui.shows("mod-git-ref") && ui.shows("mod-git-folder"));

    // Something that isn't a repository: said in the dialog.
    ui.fill_git("acme", "", "");
    ui.click("mod-git-check");
    ui.wait_until(|ui| assert!(ui.shows("mod-git-error")));

    // The URL and the folder field: Check shows the commit above the
    // consent content, and nothing is installed yet.
    ui.fill_git(&url, "", "mods/notes");
    ui.click("mod-git-check");
    ui.wait_until(|ui| assert!(ui.dialog().is_some() && ui.shows("mod-consent")));
    assert!(ui.git_form().is_none() && !ui.shows("mod-git"));
    let dialog = ui.dialog().unwrap();
    let pin = dialog.pin.clone().expect("the commit");
    assert_eq!(pin.commit, commit);
    assert_eq!(pin.subject.as_deref(), Some("Notes beside the code"));
    assert!(ui.shows("mod-consent-commit"));
    assert!(ui.shows("mod-consent-install") && ui.shows("mod-consent-turn-on"));
    assert!(ui.shows("mod-consent-run"));
    assert!(ui.mods().is_empty(), "nothing is installed before Install");

    // Install and turn on: installed at that commit with the hash shown.
    let sha = dialog.consent.consent_sha256.clone();
    ui.click("mod-consent-turn-on");
    ui.wait_until(|ui| {
        assert!(ui.dialog().is_none());
        let mods = ui.mods();
        assert_eq!(mods.len(), 1);
        assert_eq!(
            mods[0].pin.as_ref().map(|p| p.commit.as_str()),
            Some(commit.as_str())
        );
        let consent = mods[0].consent.as_ref().unwrap();
        assert!(consent.granted);
        assert_eq!(consent.consent_sha256, sha);
        assert_ne!(mods[0].state, ModState::Off);
    });
    assert!(ui.shows("mod-name-me.scratchpad"));
}

#[test]
fn install_from_git_leaves_the_mod_off() {
    let mut ui = Ui::open();
    let (url, commit) = ui.repository();
    ui.click("mod-install");
    ui.wait_until(|ui| assert!(ui.shows("mod-install-menu")));
    ui.click("mod-install-git");
    ui.wait_until(|ui| assert!(ui.shows("mod-git")));
    ui.fill_git(&url, "main", "mods/notes");
    ui.click("mod-git-check");
    ui.wait_until(|ui| assert!(ui.shows("mod-consent-install")));
    ui.click("mod-consent-install");
    ui.wait_until(|ui| {
        assert!(ui.dialog().is_none());
        let mods = ui.mods();
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0].state, ModState::Off);
        assert_eq!(mods[0].pin.as_ref().unwrap().commit, commit);
        assert!(!mods[0].consent.as_ref().unwrap().granted);
    });
}

#[test]
fn a_manifest_changed_under_the_dialog_reloads_it() {
    let mut ui = Ui::open();
    let folder = ui.folder(MANIFEST);
    ui.add(&folder);
    ui.wait_until(|ui| assert!(ui.shows("mod-consent")));
    assert!(!ui.shows("mod-consent-chip-git.write"));
    // The author adds a permission while the dialog is open.
    ui.folder(&MANIFEST.replace(
        "\"workspace.write\"]",
        "\"workspace.write\", \"git.write\"]",
    ));
    ui.click("mod-consent-turn-on");
    ui.wait_until(|ui| {
        assert!(ui.shows("mod-consent-chip-git.write"));
        let dialog = ui.dialog().unwrap();
        assert!(!dialog.busy);
        assert!(dialog.error.as_deref().unwrap().contains("changed"));
        assert!(ui.shows("mod-consent-error"));
    });
    assert!(ui.mods().is_empty(), "the refused install left nothing");
    // Turning on with what it shows now works.
    ui.click("mod-consent-turn-on");
    ui.wait_until(|ui| {
        assert!(ui.dialog().is_none());
        assert!(ui.mod_state().is_some_and(|s| s != ModState::Off));
    });
}

#[test]
fn the_switch_turns_a_consented_mod_off_and_on_without_the_dialog() {
    let mut ui = Ui::open();
    ui.install(MANIFEST);
    ui.click("mod-switch-me.scratchpad");
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Off)));
    assert!(ui.dialog().is_none());
    ui.click("mod-switch-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.mod_state().is_some_and(|s| s != ModState::Off)));
    assert!(ui.dialog().is_none(), "the user agreed to this manifest");
}

#[test]
fn a_mod_that_needs_consent_shows_review_and_the_dialog_turns_it_on() {
    let mut ui = Ui::open();
    let folder = ui.install(MANIFEST);
    // The author changes what it asks for; turning it on with the old hash
    // is refused and the running mod stops.
    let old = ui.mods()[0]
        .consent
        .as_ref()
        .unwrap()
        .consent_sha256
        .clone();
    ui.folder(&MANIFEST.replace("\"workspace.read\", ", ""));
    let daemon = ui.cx.update(|cx| Daemon::global(cx).unwrap());
    let request = ui.cx.update(|cx| {
        daemon.read(cx).request::<mm::Enable>(EnableParams {
            id: "me.scratchpad".into(),
            consent_sha256: old,
        })
    });
    let refused = ui.cx.foreground_executor().block_test(request);
    assert_eq!(refused.unwrap_err().code(), Some(MOD_CONSENT_MISMATCH));
    ui.wait_until(|ui| {
        assert_eq!(ui.mod_state(), Some(ModState::NeedsConsent));
        assert!(ui.shows("mod-review-me.scratchpad"));
        assert!(ui.shows("mod-state-me.scratchpad"));
    });
    assert!(folder.contains("scratchpad"));
    // Review shows what it asks for now.
    ui.click("mod-review-me.scratchpad");
    ui.wait_until(|ui| {
        assert!(ui.shows("mod-consent"));
        assert!(!ui.shows("mod-consent-chip-workspace.read"));
        assert!(ui.shows("mod-consent-chip-workspace.write"));
    });
    ui.click("mod-consent-turn-on");
    ui.wait_until(|ui| {
        assert!(ui.dialog().is_none());
        assert!(
            ui.mod_state()
                .is_some_and(|s| !matches!(s, ModState::Off | ModState::NeedsConsent))
        );
    });
}

#[test]
fn remove_asks_twice_and_keeps_the_data_unless_told() {
    let mut ui = Ui::open();
    let data = ui
        .fixture
        .daemon
        .data
        .join("mod-data")
        .join("me.scratchpad");
    for delete in [false, true] {
        ui.install(MANIFEST);
        write(&data, "notes.txt", "mine");
        ui.click("mod-more-me.scratchpad");
        ui.wait_until(|ui| assert!(ui.shows("mod-remove-me.scratchpad")));
        ui.click("mod-remove-me.scratchpad");
        ui.wait_until(|ui| assert!(ui.shows("mod-remove-confirm-me.scratchpad")));
        assert_eq!(ui.mods().len(), 1, "one click removes nothing");
        // Cancel backs out.
        ui.click("mod-remove-cancel-me.scratchpad");
        ui.wait_until(|ui| assert!(!ui.shows("mod-remove-confirm-me.scratchpad")));
        ui.click("mod-more-me.scratchpad");
        ui.wait_until(|ui| assert!(ui.shows("mod-remove-me.scratchpad")));
        ui.click("mod-remove-me.scratchpad");
        ui.wait_until(|ui| assert!(ui.shows("mod-remove-data-me.scratchpad")));
        if delete {
            ui.click("mod-remove-data-me.scratchpad");
            ui.wait_until(|ui| {
                assert!(
                    ui.cx
                        .read(|cx| ui.page.read(cx).removing.as_ref().unwrap().delete_data)
                )
            });
        }
        ui.click("mod-remove-go-me.scratchpad");
        ui.wait_until(|ui| assert!(ui.mods().is_empty()));
        assert_eq!(data.join("notes.txt").exists(), !delete);
    }
}

/// Installing an id whose removed mod left data says what happens to it
/// (#1018): the same folder keeps it, another folder's install deletes it.
#[test]
fn the_consent_dialog_says_what_happens_to_data_a_removed_mod_left() {
    let mut ui = Ui::open();
    let folder = ui.install(MANIFEST);
    ui.click("mod-more-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-remove-me.scratchpad")));
    ui.click("mod-remove-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-remove-go-me.scratchpad")));
    ui.click("mod-remove-go-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.mods().is_empty()));

    ui.add(&folder);
    ui.wait_until(|ui| assert!(ui.shows("mod-consent-kept")));
    assert_eq!(
        ui.dialog().unwrap().kept_data,
        Some(mm::ModKeptData {
            from: Some(folder.clone()),
            same: true
        })
    );
    ui.click("mod-consent-cancel");
    ui.wait_until(|ui| assert!(ui.dialog().is_none()));

    let other = ui.fixture.tmp.path().join("mods").join("impostor");
    write(&other, "coqo-mod.toml", MANIFEST);
    let other = std::fs::canonicalize(other).unwrap().display().to_string();
    ui.add(&other);
    ui.wait_until(|ui| assert!(ui.shows("mod-consent-kept")));
    let kept = ui.dialog().unwrap().kept_data.unwrap();
    assert_eq!(
        kept,
        mm::ModKeptData {
            from: Some(folder.clone()),
            same: false
        }
    );
    let (same, line) = kept_line(&kept);
    assert!(
        !same && line.starts_with("Data left by ") && line.contains("will be deleted"),
        "{line}"
    );
}

/// A Jira-like mod: a host, a token, and a choice with a default.
const JIRA: &str = r#"
api = 1
id = "me.scratchpad"
name = "Jira"
version = "0.1.0"
description = "Your Jira issues beside the code."
run = ["node", "main.js"]

[[settings]]
key = "host"
title = "Jira host"
type = "string"
https = true
required = true
placeholder = "https://acme.atlassian.net"

[[settings]]
key = "token"
title = "Personal access token"
description = "Kept in your keychain."
type = "secret"
required = true

[[settings]]
key = "deployment"
title = "Deployment"
type = "select"
options = ["cloud", "server"]
default = "cloud"

[[settings]]
key = "max_issues"
title = "Issues to show"
type = "number"
default = 25
min = 1
max = 200
integer = true

[[settings]]
key = "only_mine"
title = "Only my issues"
type = "boolean"
default = true
"#;

/// An obviously fake token, looked for where it must not be.
const CANARY: &str = "fake-jira-token-canary-not-real-0b9e";

impl Ui {
    fn setting(&mut self, key: &str) -> mm::ModSetting {
        let mods = self.mods();
        mods[0]
            .contributions
            .settings
            .iter()
            .find(|s| s.key == key)
            .cloned()
            .unwrap_or_else(|| panic!("no setting {key}"))
    }

    fn own_error(&mut self, key: &str) -> Option<String> {
        self.cx.read(|cx| {
            self.page
                .read(cx)
                .own_settings()
                .and_then(|o| o.errors.get(key).cloned())
        })
    }

    /// Type `text` in `key`'s field and press Enter.
    fn type_setting(&mut self, key: &str, text: &str) {
        let page = self.page.clone();
        let (key, text) = (key.to_owned(), text.to_owned());
        self.cx
            .update_window(self.window, |_, _, cx| {
                page.update(cx, |page, cx| page.commit_text(&key, &text, cx))
            })
            .unwrap();
    }

    fn type_secret(&mut self, text: &str) {
        let page = self.page.clone();
        let text = text.to_owned();
        self.cx
            .update_window(self.window, |_, window, cx| {
                page.update(cx, |page, cx| page.set_secret_text(&text, window, cx))
            })
            .unwrap();
    }

    fn user_settings(&self) -> String {
        let path = self
            .fixture
            .daemon
            .data
            .with_file_name("config")
            .join("settings.toml");
        std::fs::read_to_string(path).unwrap_or_default()
    }
}

#[test]
fn a_mods_own_settings_are_set_under_its_card_and_a_secret_never_shows() {
    let mut ui = Ui::open();
    // The consent dialog says what it will ask for.
    let folder = ui.folder(JIRA);
    ui.add(&folder);
    ui.wait_until(|ui| assert!(ui.shows("mod-consent-settings")));
    assert_eq!(
        own_settings::asks_for(&ui.dialog().unwrap().contributions.settings),
        "Jira host, Personal access token (kept in your keychain), Deployment, Issues to show, Only my issues"
    );
    ui.cx.update(|cx| {
        ui.page.update(cx, |page, cx| page.install_only(cx));
    });
    ui.wait_until(|ui| assert!(ui.shows("mod-card-me.scratchpad")));

    // Required settings without a value: Needs setup, which opens them.
    ui.wait_until(|ui| assert!(ui.shows("mod-needs-setup-me.scratchpad")));
    assert!(!ui.shows("mod-own-settings-me.scratchpad"));
    ui.click("mod-set-up-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-own-settings-me.scratchpad")));
    ui.click("mod-own-settings-close-me.scratchpad");
    ui.wait_until(|ui| assert!(!ui.shows("mod-own-settings-me.scratchpad")));
    // A mod view's `open_settings` (#930) reveals the card, and opens them.
    ui.cx
        .update(|cx| crate::mods::reveal_in_settings("me.scratchpad", cx));
    ui.wait_until(|ui| {
        assert!(ui.shows("mod-own-settings-me.scratchpad"));
        let revealed = ui
            .cx
            .read(|cx| ui.page.read(cx).revealed().map(str::to_owned));
        assert_eq!(revealed.as_deref(), Some("me.scratchpad"));
    });
    ui.click("mod-own-settings-close-me.scratchpad");
    ui.wait_until(|ui| assert!(!ui.shows("mod-own-settings-me.scratchpad")));
    // And the overflow menu's Settings.
    ui.click("mod-more-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-settings-me.scratchpad")));
    ui.click("mod-settings-me.scratchpad");
    ui.wait_until(|ui| {
        assert!(ui.shows("mod-own-settings-me.scratchpad"));
        assert!(!ui.shows("mod-more-menu-me.scratchpad"));
    });
    for id in [
        "setting-me.scratchpad-host",
        "setting-required-me.scratchpad-host",
        "secret-status-me.scratchpad-token",
        "secret-set-me.scratchpad-token",
        "setting-me.scratchpad-deployment-cloud",
        "setting-me.scratchpad-max_issues",
        "setting-me.scratchpad-only_mine",
    ] {
        assert!(ui.shows(&format!("mod-{id}")), "{id}");
    }
    assert!(
        !ui.shows("mod-secret-remove-me.scratchpad-token"),
        "nothing to remove"
    );

    // A bad host is refused, with the daemon's reason; a good one is
    // written to the user's file.
    ui.type_setting("host", "http://jira.example");
    ui.wait_until(|ui| {
        let error = ui.own_error("host").expect("an error");
        assert!(error.contains("https"), "{error}");
        assert!(ui.shows("mod-setting-error-me.scratchpad-host"));
    });
    assert!(!ui.setting("host").set);
    ui.type_setting("host", "https://jira.example");
    ui.wait_until(|ui| {
        assert_eq!(ui.own_error("host"), None);
        assert_eq!(
            ui.setting("host").value,
            Some(serde_json::json!("https://jira.example"))
        );
        assert!(!ui.shows("mod-setting-required-me.scratchpad-host"));
    });
    assert!(
        ui.user_settings()
            .contains("[mods.\"me.scratchpad\"]\nhost = \"https://jira.example\""),
        "{}",
        ui.user_settings()
    );

    // A select.
    ui.click("mod-setting-me.scratchpad-deployment-server");
    ui.wait_until(|ui| {
        assert_eq!(
            ui.setting("deployment").value,
            Some(serde_json::json!("server"))
        )
    });

    // A number: checked here first, then by the daemon; Reset is the
    // default again.
    ui.type_setting("max_issues", "2.5");
    ui.wait_until(|ui| {
        assert_eq!(
            ui.own_error("max_issues").as_deref(),
            Some("Enter a whole number.")
        )
    });
    ui.type_setting("max_issues", "500");
    ui.wait_until(|ui| {
        assert!(
            ui.own_error("max_issues")
                .is_some_and(|e| e.contains("200"))
        )
    });
    ui.type_setting("max_issues", "50");
    ui.wait_until(|ui| {
        assert_eq!(ui.setting("max_issues").value, Some(serde_json::json!(50)));
        assert_eq!(ui.own_error("max_issues"), None);
        assert!(ui.shows("mod-setting-reset-me.scratchpad-max_issues"));
    });
    ui.click("mod-setting-reset-me.scratchpad-max_issues");
    ui.wait_until(|ui| assert_eq!(ui.setting("max_issues").value, None));
    // A switch, on by default.
    ui.click("mod-setting-me.scratchpad-only_mine");
    ui.wait_until(|ui| {
        assert_eq!(
            ui.setting("only_mine").value,
            Some(serde_json::json!(false))
        )
    });

    // The secret: set, replaced, removed. Only "Set" shows.
    ui.click("mod-secret-set-me.scratchpad-token");
    ui.wait_until(|ui| assert!(ui.shows("mod-secret-field-me.scratchpad-token")));
    ui.type_secret(CANARY);
    ui.click("mod-secret-save-me.scratchpad-token");
    ui.wait_until(|ui| {
        let token = ui.setting("token");
        assert!(
            token.set && !token.missing && token.value.is_none(),
            "{token:?}"
        );
        assert!(!ui.shows("mod-secret-field-me.scratchpad-token"));
        assert!(ui.shows("mod-secret-remove-me.scratchpad-token"));
        assert!(!ui.shows("mod-needs-setup-me.scratchpad"), "set up now");
    });
    ui.click("mod-secret-set-me.scratchpad-token");
    ui.wait_until(|ui| assert!(ui.shows("mod-secret-field-me.scratchpad-token")));
    ui.type_secret(&format!("{CANARY}-2"));
    ui.click("mod-secret-save-me.scratchpad-token");
    ui.wait_until(|ui| assert!(!ui.shows("mod-secret-field-me.scratchpad-token")));
    assert!(ui.setting("token").set);
    let file = ui.user_settings();
    assert!(!file.contains(CANARY), "{file}");
    let list = format!("{:?}", ui.mods());
    assert!(!list.contains(CANARY), "{list}");
    ui.click("mod-secret-remove-me.scratchpad-token");
    ui.wait_until(|ui| {
        assert!(!ui.setting("token").set);
        assert!(ui.shows("mod-needs-setup-me.scratchpad"));
    });

    // An edit by hand shows in the open field.
    let path = ui
        .fixture
        .daemon
        .data
        .with_file_name("config")
        .join("settings.toml");
    std::fs::write(
        &path,
        ui.user_settings().replace("jira.example", "jira2.example"),
    )
    .unwrap();
    ui.wait_until(|ui| {
        let input = ui.cx.read(|cx| {
            ui.page
                .read(cx)
                .own_settings()
                .map(|o| o.input_text("host", cx))
        });
        let value = ui.setting("host").value;
        let file = ui.user_settings();
        assert_eq!(
            input.flatten().as_deref(),
            Some("https://jira2.example"),
            "{value:?} {file}"
        );
    });

    // Removed with its data: the table goes.
    ui.click("mod-more-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-remove-me.scratchpad")));
    ui.click("mod-remove-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-remove-data-me.scratchpad")));
    ui.click("mod-remove-data-me.scratchpad");
    ui.wait_until(|ui| {
        assert!(
            ui.cx
                .read(|cx| ui.page.read(cx).removing.as_ref().unwrap().delete_data)
        )
    });
    ui.click("mod-remove-go-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.mods().is_empty()));
    assert!(
        !ui.user_settings().contains("me.scratchpad"),
        "{}",
        ui.user_settings()
    );
}

#[test]
fn a_mod_without_settings_has_no_settings_entry() {
    let mut ui = Ui::open();
    ui.install(MANIFEST);
    ui.click("mod-more-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-remove-me.scratchpad")));
    assert!(!ui.shows("mod-settings-me.scratchpad"));
    assert!(!ui.shows("mod-needs-setup-me.scratchpad"));
}

#[test]
fn a_fields_text_becomes_its_value() {
    let number = |integer| mm::ModSetting {
        key: "n".into(),
        title: "N".into(),
        description: None,
        kind: mm::ModSettingType::Number,
        default: Some(serde_json::json!(20)),
        options: vec![],
        placeholder: None,
        required: false,
        pattern: None,
        https: false,
        min: None,
        max: None,
        integer,
        set: false,
        value: None,
        missing: false,
    };
    assert_eq!(
        own_settings::text_value(&number(true), " 50 "),
        Ok(Some(serde_json::json!(50)))
    );
    assert!(own_settings::text_value(&number(true), "2.5").is_err());
    assert_eq!(
        own_settings::text_value(&number(false), "2.5"),
        Ok(Some(serde_json::json!(2.5)))
    );
    assert_eq!(
        own_settings::text_value(&number(true), "  "),
        Ok(None),
        "empty: the default"
    );
    assert_eq!(own_settings::hint(&number(true)), "Default: 20");
}

fn failed() -> ModInfo {
    ModInfo {
        secrets_withheld: false,
        id: "acme.broken".into(),
        name: "acme.broken".into(),
        version: String::new(),
        description: None,
        authors: vec![],
        homepage: None,
        source: ModSource::Local(LocalSource {
            path: "/srv/broken".into(),
        }),
        pin: None,
        previous: None,
        upstream: None,
        state: ModState::Failed,
        message: Some("The manifest has 1 error.".into()),
        problems: vec![ModProblem {
            severity: mm::ProblemSeverity::Error,
            field: "run".into(),
            message: "must name a program".into(),
        }],
        consent: None,
        contributions: ModContributions::default(),
    }
}

fn headless() -> (TestAppContext, AnyWindowHandle, Entity<ModsPage>) {
    let cx = TestAppContext::single();
    let (window, page) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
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
        .unwrap()
    });
    (cx, window, page)
}

fn shows(cx: &mut TestAppContext, window: AnyWindowHandle, id: &str) -> bool {
    cx.run_until_parked();
    let id = name(id);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
    .unwrap()
}

/// A mod an agent restarted runs without its secrets (#1019): its card
/// says so quietly, and the line goes once the user starts it.
#[test]
fn a_card_says_when_an_agent_started_mod_runs_without_its_secrets() {
    let (mut cx, window, page) = headless();
    let set = |cx: &mut TestAppContext, withheld: bool| {
        let mut m = git_mod(None);
        m.secrets_withheld = withheld;
        show(cx, &page, vec![m]);
    };
    set(&mut cx, true);
    assert!(shows(&mut cx, window, "mod-withheld-acme.deploys"));
    set(&mut cx, false);
    assert!(!shows(&mut cx, window, "mod-withheld-acme.deploys"));
    assert_eq!(
        WITHHELD,
        "Started by an agent: secrets withheld. Restart to use them."
    );
}

#[test]
fn a_failed_manifest_shows_its_problems_on_the_card() {
    let (mut cx, window, page) = headless();
    cx.update(|cx| {
        page.update(cx, |p, cx| {
            p.set_for_tests(
                ModsList {
                    mods: vec![failed()],
                    lock_problem: None,
                },
                None,
                cx,
            )
        })
    });
    assert!(shows(&mut cx, window, "mod-card-acme.broken"));
    assert!(shows(&mut cx, window, "mod-state-acme.broken"));
    assert!(shows(&mut cx, window, "mod-problems-acme.broken"));
    assert!(
        !shows(&mut cx, window, "mod-chips-acme.broken"),
        "no consent, no chips"
    );
    assert!(!shows(&mut cx, window, "mod-review-acme.broken"));
}

#[test]
fn a_broken_lock_is_shown_on_the_page() {
    let (mut cx, window, page) = headless();
    cx.update(|cx| {
        page.update(cx, |p, cx| {
            p.set_for_tests(
                ModsList {
                    mods: vec![],
                    lock_problem: Some("installed.toml: expected a table".into()),
                },
                None,
                cx,
            )
        })
    });
    assert!(shows(&mut cx, window, "mod-lock-problem"));
    assert!(!shows(&mut cx, window, "mod-empty"));
}

fn git_mod(upstream: Option<mm::ModUpstream>) -> ModInfo {
    ModInfo {
        secrets_withheld: false,
        id: "acme.deploys".into(),
        name: "Deploys".into(),
        version: "0.3.0".into(),
        state: ModState::Running,
        source: ModSource::Git(GitSource {
            url: "https://github.com/acme/coqo-deploys.git".into(),
            reference: Some("main".into()),
            subdir: None,
        }),
        pin: Some(ModPin {
            commit: "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
            committed_at: "2026-11-30T10:00:00Z".into(),
            subject: None,
        }),
        upstream,
        consent: Some(consent(&["workspace.read", "git.read"])),
        problems: vec![],
        message: None,
        ..failed()
    }
}

fn found(behind: Option<u32>) -> mm::ModUpstream {
    mm::ModUpstream {
        track: "main".into(),
        head: Some("9f8e7d6c5b4a9f8e7d6c5b4a9f8e7d6c5b4a9f8e".into()),
        head_date: Some("2026-12-04T09:00:00Z".into()),
        behind,
        latest_tag: None,
        warning: None,
        checked_at: "2026-12-05T09:00:00Z".into(),
        compare_url: Some(
            "https://github.com/acme/coqo-deploys/compare/a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2...9f8e7d6c5b4a9f8e7d6c5b4a9f8e7d6c5b4a9f8e".into(),
        ),
        range: Some("a1b2c3d..9f8e7d6".into()),
        problem: None,
        pin: "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
    }
}

#[test]
fn the_source_line_says_how_far_behind_upstream_is() {
    let m = git_mod(Some(found(Some(12))));
    let line = |m: &ModInfo| source_line(&m.source, m.pin.as_ref(), m.upstream.as_ref());
    assert!(
        line(&m).ends_with(" · 12 commits behind main"),
        "{}",
        line(&m)
    );
    let one = git_mod(Some(found(Some(1))));
    assert!(line(&one).ends_with(" · 1 commit behind main"));
    let same = git_mod(Some(found(Some(0))));
    assert!(line(&same).ends_with(" · up to date"));
    // A tag: the newer release and its distance.
    let mut tag = found(Some(12));
    tag.track = "v1.0.0".into();
    tag.latest_tag = Some("v1.4.0".into());
    assert!(line(&git_mod(Some(tag))).ends_with(" · v1.4.0 available, 12 commits"));
    // Rewritten history has no count; a failed check says so.
    let mut rewritten = found(None);
    rewritten.warning = Some("main no longer contains the pinned commit".into());
    assert!(!line(&git_mod(Some(rewritten))).contains("commit behind"));
    let mut offline = found(None);
    offline.problem = Some("can't reach github.com".into());
    assert!(line(&git_mod(Some(offline))).ends_with(" · couldn't check"));
    // Before any check, and for a local mod, nothing is added.
    assert!(line(&git_mod(None)).ends_with(" · 30 Nov") || line(&git_mod(None)).contains("30 Nov"));
    assert!(!line(&git_mod(None)).contains("behind"));
}

fn show(cx: &mut TestAppContext, page: &Entity<ModsPage>, mods: Vec<ModInfo>) {
    cx.update(|cx| {
        page.update(cx, |p, cx| {
            p.set_for_tests(
                ModsList {
                    mods,
                    lock_problem: None,
                },
                None,
                cx,
            )
        })
    });
}

fn click(cx: &mut TestAppContext, window: AnyWindowHandle, id: &str) {
    cx.run_until_parked();
    let id = name(id);
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[test]
fn review_changes_opens_the_hosts_compare_page() {
    let (mut cx, window, page) = headless();
    let up = found(Some(12));
    let url = up.compare_url.clone().unwrap();
    show(&mut cx, &page, vec![git_mod(Some(up))]);
    assert!(shows(&mut cx, window, "mod-name-acme.deploys"));
    assert!(shows(&mut cx, window, "mod-changes-acme.deploys"));
    assert!(!shows(&mut cx, window, "mod-range-acme.deploys"));
    assert_eq!(cx.opened_url(), None);
    click(&mut cx, window, "mod-changes-acme.deploys");
    assert_eq!(cx.opened_url().as_deref(), Some(url.as_str()));
}

#[test]
fn an_unknown_host_shows_the_range_with_a_copy_button() {
    let (mut cx, window, page) = headless();
    let mut up = found(Some(12));
    up.compare_url = None;
    show(&mut cx, &page, vec![git_mod(Some(up))]);
    assert!(!shows(&mut cx, window, "mod-changes-acme.deploys"));
    assert!(shows(&mut cx, window, "mod-range-acme.deploys"));
    click(&mut cx, window, "mod-copy-range-acme.deploys");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("a1b2c3d..9f8e7d6")
    );
    assert_eq!(cx.opened_url(), None);
}

#[test]
fn up_to_date_and_unchecked_mods_have_nothing_to_review() {
    let (mut cx, window, page) = headless();
    let mut same = found(Some(0));
    (same.compare_url, same.range) = (None, None);
    show(&mut cx, &page, vec![git_mod(Some(same))]);
    assert!(shows(&mut cx, window, "mod-name-acme.deploys"));
    assert!(!shows(&mut cx, window, "mod-changes-acme.deploys"));
    assert!(!shows(&mut cx, window, "mod-range-acme.deploys"));
    show(&mut cx, &page, vec![git_mod(None)]);
    assert!(shows(&mut cx, window, "mod-card-acme.deploys"));
    assert!(!shows(&mut cx, window, "mod-changes-acme.deploys"));
}

#[test]
fn a_moved_tag_or_rewritten_history_is_a_warning_on_the_card() {
    let (mut cx, window, page) = headless();
    let mut up = found(None);
    up.warning = Some("main no longer contains the pinned commit".into());
    show(&mut cx, &page, vec![git_mod(Some(up))]);
    assert!(shows(&mut cx, window, "mod-upstream-warning-acme.deploys"));
    // The commits are not counted, but the change can still be reviewed.
    assert!(shows(&mut cx, window, "mod-changes-acme.deploys"));
}

#[test]
fn check_now_is_in_the_menu_of_git_mods_only() {
    let (mut cx, window, page) = headless();
    show(&mut cx, &page, vec![git_mod(None)]);
    click(&mut cx, window, "mod-more-acme.deploys");
    assert!(shows(&mut cx, window, "mod-more-menu-acme.deploys"));
    assert!(shows(&mut cx, window, "mod-check-acme.deploys"));

    let (mut cx, window, page) = headless();
    let mut local = failed();
    local.id = "acme.local".into();
    show(&mut cx, &page, vec![local]);
    click(&mut cx, window, "mod-more-acme.local");
    assert!(shows(&mut cx, window, "mod-more-menu-acme.local"));
    assert!(!shows(&mut cx, window, "mod-check-acme.local"));
    assert!(shows(&mut cx, window, "mod-remove-acme.local"));
}

#[test]
fn check_now_counts_the_commits_behind_in_a_real_daemon() {
    use coqo_git::testing::Fixture as Repo;
    let mut ui = Ui::open();
    let (url, commit) = ui.repository();
    ui.click("mod-install");
    ui.wait_until(|ui| assert!(ui.shows("mod-install-menu")));
    ui.click("mod-install-git");
    ui.wait_until(|ui| assert!(ui.shows("mod-git")));
    ui.fill_git(&url, "main", "mods/notes");
    ui.click("mod-git-check");
    ui.wait_until(|ui| assert!(ui.shows("mod-consent-install")));
    ui.click("mod-consent-install");
    ui.wait_until(|ui| assert_eq!(ui.mods().len(), 1));
    assert_eq!(ui.mods()[0].upstream, None, "nothing checked yet");

    // Upstream moves on: two commits, one of them in the mod's folder.
    let work = Repo::clone_of(
        &ui.fixture.tmp.path().join("mod-remote.git"),
        &ui.fixture.tmp.path().join("mod-second"),
    );
    work.write("README.md", "outside the mod\n");
    work.commit_all("Outside");
    work.write("mods/notes/main.js", "// notes 2\n");
    let head = work.commit_all("Inside");
    work.git(&["push", "-q", "origin", "main"]);

    ui.click("mod-more-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-check-me.scratchpad")));
    ui.click("mod-check-me.scratchpad");
    ui.wait_until(|ui| {
        let up = ui.mods()[0].upstream.clone().expect("a finding");
        assert_eq!(up.behind, Some(1), "only the folder's commits count");
        assert_eq!(up.head.as_deref(), Some(head.as_str()));
    });
    assert_eq!(
        ui.mods()[0].pin.as_ref().unwrap().commit,
        commit,
        "not updated"
    );
    // No web page for a file:// repository: the range and a copy button.
    ui.wait_until(|ui| assert!(ui.shows("mod-range-me.scratchpad")));
}

/// Board 8's Mods column and the consent dialog, offscreen, dark and light
/// (`#[ignore]`: needs a GPU). `COQO_SHOT_DIR=docs/design/screenshots cargo
/// test -p coqo --bin coqo mods_screenshots -- --ignored`.
#[test]
#[ignore = "needs a GPU"]
fn mods_screenshots() {
    use coqo_ui::test::render_offscreen;
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mod_info = |id: &str, name: &str, state: ModState, coqo: &[&str], description: &str| {
        let mut c = consent(coqo);
        c.network = vec!["tickets.acme.example".into()];
        c.processes = vec![];
        c.files = vec![];
        ModInfo {
            secrets_withheld: false,
            id: id.into(),
            name: name.into(),
            version: "0.2.0".into(),
            description: Some(description.into()),
            state,
            consent: Some(c),
            source: ModSource::Local(LocalSource {
                path: format!("/home/me/code/{name}").to_lowercase(),
            }),
            problems: vec![],
            message: None,
            ..failed()
        }
    };
    let mut crashed = mod_info(
        "acme.deploys",
        "Deploys",
        ModState::Crashed,
        &["workspace.read", "git.read"],
        "Recent deploys of this project, with a link to each.",
    );
    crashed.message = Some("exited with code 1: Error: Cannot find module 'main.js'".into());
    let mut review = mod_info(
        "acme.notes",
        "Notes",
        ModState::NeedsConsent,
        &["workspace.read"],
        "Notes beside the code.",
    );
    review.message = Some("What it runs or may do changed since you agreed.".into());
    let list = ModsList {
        mods: vec![
            mod_info(
                "acme.tickets",
                "Tickets",
                ModState::Running,
                &["workspace.read", "questions.write", "alerts.raise"],
                "Your team's tickets, linked to the code they touch.",
            ),
            crashed,
            review,
            mod_info(
                "acme.glance",
                "Git glance",
                ModState::Off,
                &["git.read"],
                "Recent commits and changed files at a glance.",
            ),
            failed(),
        ],
        lock_problem: None,
    };
    let mut dialog = Dialog::for_mod(&list.mods[0]).unwrap();
    dialog.consent.tools = vec![mm::ModTool {
        name: "recent_tickets".into(),
        description: "List the tickets linked to a file.".into(),
        input_schema: serde_json::json!({}),
    }];
    dialog.contributions.tabs = vec![mm::ModTab {
        id: "board".into(),
        title: "Tickets".into(),
        icon: None,
    }];
    dialog.contributions.panes = vec![mm::ModPane {
        id: "mine".into(),
        title: "My tickets".into(),
        order: 20,
        icon: None,
    }];
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for (what, with_dialog, height) in [("", false, 1000.), ("-consent", true, 1000.)] {
            let (list, dialog) = (list.clone(), with_dialog.then(|| dialog.clone()));
            let image = render_offscreen(appearance, size(900., height), move |window, cx| {
                cx.new(|cx| {
                    let mut page = ModsPage::new(window, cx);
                    page.list.value = Some(list);
                    page.dialog = dialog;
                    page
                })
            })
            .expect("offscreen render");
            let path = dir.join(format!("mods-settings{what}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
    // The git install dialog, then its consent with the commit.
    let git = ModSource::Git(GitSource {
        url: "https://github.com/acme/coqo-tickets.git".into(),
        reference: Some("v0.2.0".into()),
        subdir: None,
    });
    let mut git_dialog = dialog.clone();
    git_dialog.target = Target::Install(git.clone());
    git_dialog.source = git;
    git_dialog.pin = Some(ModPin {
        commit: "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
        committed_at: "2026-11-30T10:12:00Z".into(),
        subject: Some("Link tickets to the files they touch".into()),
    });
    git_dialog.consent.folder =
        "/home/me/.local/share/coqo/mods/store/acme.tickets/a1b2c3d4e5f6".into();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for what in ["-git", "-git-consent"] {
            let (list, git_dialog) = (list.clone(), git_dialog.clone());
            let image = render_offscreen(appearance, size(900., 1000.), move |window, cx| {
                cx.new(|cx| {
                    let mut page = ModsPage::new(window, cx);
                    page.list.value = Some(list);
                    if what == "-git" {
                        page.git = Some(GitForm::default());
                        page.set_git_fields("acme/coqo-tickets@v0.2.0", "", "", window, cx);
                    } else {
                        page.dialog = Some(git_dialog);
                    }
                    page
                })
            })
            .expect("offscreen render");
            let path = dir.join(format!("mods-settings{what}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}

/// Cards that are behind upstream, offscreen, dark and light (`#[ignore]`:
/// needs a GPU). `COQO_SHOT_DIR=… cargo test -p coqo --bin coqo
/// upstream_screenshots -- --ignored`.
#[test]
#[ignore = "needs a GPU"]
fn upstream_screenshots() {
    use coqo_ui::test::render_offscreen;
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut tag = git_mod(Some({
        let mut up = found(Some(12));
        up.track = "v1.0.0".into();
        up.latest_tag = Some("v1.4.0".into());
        up
    }));
    tag.id = "acme.tagged".into();
    tag.name = "Tagged".into();
    let mut rewritten = git_mod(Some({
        let mut up = found(None);
        up.warning = Some("main no longer contains the pinned commit".into());
        up.compare_url = None;
        up
    }));
    rewritten.id = "acme.rewritten".into();
    rewritten.name = "Rewritten".into();
    let mut same = git_mod(Some({
        let mut up = found(Some(0));
        (up.compare_url, up.range) = (None, None);
        up
    }));
    same.id = "acme.current".into();
    same.name = "Current".into();
    let list = ModsList {
        mods: vec![git_mod(Some(found(Some(12)))), tag, rewritten, same],
        lock_problem: None,
    };
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let list = list.clone();
        let image = render_offscreen(appearance, size(900., 800.), move |window, cx| {
            cx.new(|cx| {
                let mut page = ModsPage::new(window, cx);
                page.list.value = Some(list);
                page
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("mods-upstream-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

/// A Jira-like mod's own settings, with the host and token set, under its
/// card, and a mod that needs setup; offscreen, dark and light (`#[ignore]`:
/// needs a GPU). `COQO_SHOT_DIR=docs/design/screenshots cargo test -p coqo
/// --bin coqo mods_own_settings_screenshots -- --ignored`.
#[test]
#[ignore = "needs a GPU"]
fn mods_own_settings_screenshots() {
    use coqo_ui::test::render_offscreen;
    use serde_json::json;
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let setting = |key: &str, title: &str, kind: mm::ModSettingType| mm::ModSetting {
        key: key.into(),
        title: title.into(),
        description: None,
        kind,
        default: None,
        options: vec![],
        placeholder: None,
        required: false,
        pattern: None,
        https: false,
        min: None,
        max: None,
        integer: false,
        set: false,
        value: None,
        missing: false,
    };
    let mut host = setting("host", "Jira host", mm::ModSettingType::String);
    host.description = Some("Your Jira site, https only.".into());
    host.required = true;
    host.https = true;
    host.placeholder = Some("https://acme.atlassian.net".into());
    host.set = true;
    host.value = Some(json!("https://acme.atlassian.net"));
    let mut token = setting("token", "Personal access token", mm::ModSettingType::Secret);
    token.description = Some("Kept in your keychain.".into());
    token.required = true;
    token.set = true;
    let mut project = setting("project", "Default project", mm::ModSettingType::String);
    project.placeholder = Some("ACME".into());
    let mut issues = setting("max_issues", "Issues to show", mm::ModSettingType::Number);
    issues.default = Some(json!(25));
    issues.integer = true;
    issues.min = Some(1.);
    issues.max = Some(200.);
    let mut deployment = setting("deployment", "Deployment", mm::ModSettingType::Select);
    deployment.options = vec!["cloud".into(), "server".into()];
    deployment.default = Some(json!("cloud"));
    let mut mine = setting("only_mine", "Only my issues", mm::ModSettingType::Boolean);
    mine.default = Some(json!(true));
    let mut c = consent(&["workspace.read", "git.read"]);
    c.network = vec!["acme.atlassian.net".into()];
    c.processes = vec![];
    c.files = vec![];
    let jira = ModInfo {
        secrets_withheld: false,
        id: "acme.jira".into(),
        name: "Jira".into(),
        version: "0.3.0".into(),
        description: Some("Your Jira issues beside the code.".into()),
        state: ModState::Running,
        consent: Some(c.clone()),
        source: ModSource::Local(LocalSource {
            path: "/home/me/code/coqo-jira".into(),
        }),
        problems: vec![],
        message: None,
        contributions: ModContributions {
            settings: vec![host, token, project, issues, deployment, mine],
            ..ModContributions::default()
        },
        ..failed()
    };
    let mut wiki_host = setting("host", "Confluence host", mm::ModSettingType::String);
    wiki_host.required = true;
    wiki_host.missing = true;
    let mut wiki_token = setting("token", "API token", mm::ModSettingType::Secret);
    wiki_token.required = true;
    wiki_token.missing = true;
    let wiki = ModInfo {
        secrets_withheld: false,
        id: "acme.wiki".into(),
        name: "Wiki".into(),
        description: Some("Pages linked to the code they describe.".into()),
        source: ModSource::Local(LocalSource {
            path: "/home/me/code/coqo-wiki".into(),
        }),
        contributions: ModContributions {
            settings: vec![wiki_host, wiki_token],
            ..ModContributions::default()
        },
        ..jira.clone()
    };
    let list = ModsList {
        mods: vec![jira, wiki],
        lock_problem: None,
    };
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let list = list.clone();
        let image = render_offscreen(appearance, size(900., 900.), move |window, cx| {
            cx.new(|cx| {
                let mut page = ModsPage::new(window, cx);
                page.list.value = Some(list);
                page.open_settings("acme.jira", window, cx);
                page
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("mods-own-settings-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

// ---- update and roll back (#933) ---------------------------------------------------

fn plan(needs_consent: bool) -> mm::ModUpdatePlan {
    let mut c = consent(&["workspace.read", "git.read", "git.write"]);
    c.granted = !needs_consent;
    c.folder = "/home/me/.local/share/coqo/mods/store/acme.deploys/9f8e7d6c5b4a".into();
    c.network = vec![];
    c.files = vec![];
    c.processes = vec![];
    if needs_consent {
        c.run = vec!["node".into(), "dist/main.js".into()];
    }
    mm::ModUpdatePlan {
        id: "acme.deploys".into(),
        from: ModPin {
            commit: "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
            committed_at: "2026-11-30T10:00:00Z".into(),
            subject: None,
        },
        to: ModPin {
            commit: "9f8e7d6c5b4a9f8e7d6c5b4a9f8e7d6c5b4a9f8e".into(),
            committed_at: "2026-12-04T09:00:00Z".into(),
            subject: Some("Stage deploy notes with the release".into()),
        },
        track: "main".into(),
        rollback: false,
        version_from: "0.3.0".into(),
        version_to: Some("0.4.0".into()),
        name: Some("Deploys".into()),
        commits: Some(12),
        run_changed: needs_consent.then(|| mm::ModRunChange {
            from: vec!["node".into(), "main.js".into()],
            to: vec!["node".into(), "dist/main.js".into()],
        }),
        permissions_diff: mm::ModPermissionsDiff {
            coqo: mm::ModListDiff {
                added: if needs_consent {
                    vec!["git.write".into()]
                } else {
                    vec![]
                },
                removed: vec![],
            },
            network: mm::ModListDiff {
                added: vec![],
                removed: if needs_consent {
                    vec!["deploys.acme.example".into()]
                } else {
                    vec![]
                },
            },
            ..Default::default()
        },
        tools_diff: mm::ModToolsDiff {
            added: if needs_consent {
                vec![mm::ModTool {
                    name: "recent_deploys".into(),
                    description: "List the latest deploys.".into(),
                    input_schema: serde_json::json!({}),
                }]
            } else {
                vec![]
            },
            ..Default::default()
        },
        contributions_diff: mm::ModContributionsDiff {
            added: ModContributions {
                tabs: vec![mm::ModTab {
                    id: "history".into(),
                    title: "Deploy history".into(),
                    icon: None,
                }],
                ..Default::default()
            },
            removed: ModContributions {
                commands: vec![mm::ModCommand {
                    id: "refresh".into(),
                    title: "Deploys: Refresh".into(),
                    tab: None,
                }],
                ..Default::default()
            },
        },
        needs_consent,
        consent: Some(c),
        repository_check: mm::RepositoryCheck::Same,
        warnings: vec![],
        compare_url: Some("https://github.com/acme/coqo-deploys/compare/a1b2c3d...9f8e7d6".into()),
        range: Some("a1b2c3d..9f8e7d6".into()),
        problems: vec![],
    }
}

#[test]
fn the_update_dialog_lists_what_changes() {
    use update::{Sign, consent_lines, contribution_lines, update_meta};
    let mut p = plan(true);
    p.contributions_diff.added.settings = vec![mm::ModSetting {
        key: "host".into(),
        title: "Jira host".into(),
        description: None,
        kind: mm::ModSettingType::String,
        default: None,
        options: vec![],
        placeholder: None,
        required: true,
        pattern: None,
        https: true,
        min: None,
        max: None,
        integer: false,
        set: false,
        value: None,
        missing: true,
    }];
    let lines = consent_lines(&p);
    let keys: Vec<(&str, Sign)> = lines.iter().map(|l| (l.key.as_str(), l.sign)).collect();
    assert_eq!(
        keys,
        [
            ("run-from", Sign::Removed),
            ("run-to", Sign::Added),
            ("perm-added-git.write", Sign::Added),
            ("network-removed-deploys.acme.example", Sign::Removed),
            ("tool-added-recent_deploys", Sign::Added),
        ]
    );
    assert!(lines[2].write, "a write permission is sand");
    assert_eq!(lines[2].text, "stage and commit");
    assert_eq!(lines[1].text, "node dist/main.js");
    let adds: Vec<String> = contribution_lines(&p).into_iter().map(|l| l.key).collect();
    assert_eq!(
        adds,
        [
            "tab-added-history",
            "setting-added-host",
            "command-removed-refresh"
        ]
    );
    assert_eq!(
        update_meta(&p),
        "from a1b2c3d · 0.3.0 → 0.4.0 · 12 commits on main"
    );
    assert!(consent_lines(&plan(false)).is_empty());
}

#[test]
fn update_shows_on_a_card_behind_upstream_and_roll_back_in_its_menu() {
    let (mut cx, window, page) = headless();
    let mut behind = git_mod(Some(found(Some(12))));
    behind.previous = Some(ModPin {
        commit: "0011223344556677889900112233445566778899".into(),
        committed_at: "2026-11-20T10:00:00Z".into(),
        subject: None,
    });
    let mut current = git_mod(Some({
        let mut up = found(Some(0));
        up.head = Some(up.pin.clone());
        (up.compare_url, up.range) = (None, None);
        up
    }));
    current.id = "acme.current".into();
    cx.update(|cx| {
        page.update(cx, |p, cx| {
            p.set_for_tests(
                ModsList {
                    mods: vec![behind, current],
                    lock_problem: None,
                },
                None,
                cx,
            )
        })
    });
    assert!(shows(&mut cx, window, "mod-update-acme.deploys"));
    assert!(
        !shows(&mut cx, window, "mod-update-acme.current"),
        "up to date"
    );
    click(&mut cx, window, "mod-more-acme.deploys");
    assert!(shows(&mut cx, window, "mod-rollback-acme.deploys"));
    click(&mut cx, window, "mod-more-acme.current");
    assert!(
        !shows(&mut cx, window, "mod-rollback-acme.current"),
        "no previous pin"
    );
}

#[test]
fn the_update_dialog_asks_for_consent_only_when_it_changed() {
    let (mut cx, window, page) = headless();
    for (needs, action) in [(true, "Update and agree"), (false, "Update")] {
        cx.update(|cx| {
            page.update(cx, |p, cx| {
                p.update = Some(update::UpdateDialog {
                    name: "Deploys".into(),
                    plan: plan(needs),
                    error: None,
                    busy: false,
                });
                assert_eq!(p.update.as_ref().unwrap().action(), action);
                cx.notify();
            })
        });
        assert!(shows(&mut cx, window, "mod-update"));
        assert!(shows(&mut cx, window, "mod-update-review"));
        assert!(shows(&mut cx, window, "mod-update-tab-added-history"));
        assert_eq!(shows(&mut cx, window, "mod-update-consent"), needs);
        assert_eq!(
            shows(&mut cx, window, "mod-update-perm-added-git.write"),
            needs
        );
        assert_eq!(shows(&mut cx, window, "mod-update-same"), !needs);
    }
}

/// The manifest at the next commit: it asks to read git too, and adds a
/// tab.
fn next_manifest() -> String {
    MANIFEST.replace(
        "coqo = [\"workspace.read\", \"workspace.write\"]",
        "coqo = [\"workspace.read\", \"workspace.write\", \"git.read\"]",
    ) + "\n[[tabs]]\nid = \"board\"\ntitle = \"Board\"\n"
}

#[test]
fn update_and_agree_applies_and_roll_back_brings_the_commit_back() {
    use coqo_git::testing::Fixture as Repo;
    let mut ui = Ui::open();
    let (url, first) = ui.repository();
    ui.click("mod-install");
    ui.wait_until(|ui| assert!(ui.shows("mod-install-menu")));
    ui.click("mod-install-git");
    ui.wait_until(|ui| assert!(ui.shows("mod-git")));
    ui.fill_git(&url, "main", "mods/notes");
    ui.click("mod-git-check");
    ui.wait_until(|ui| assert!(ui.shows("mod-consent-turn-on")));
    ui.click("mod-consent-turn-on");
    ui.wait_until(|ui| {
        let mods = ui.mods();
        assert_eq!(mods.len(), 1);
        assert!(mods[0].consent.as_ref().unwrap().granted);
    });

    let work = Repo::clone_of(
        &ui.fixture.tmp.path().join("mod-remote.git"),
        &ui.fixture.tmp.path().join("mod-second"),
    );
    work.write("mods/notes/coqo-mod.toml", &next_manifest());
    let head = work.commit_all("Read git, add a board");
    work.git(&["push", "-q", "origin", "main"]);

    ui.click("mod-more-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-check-me.scratchpad")));
    ui.click("mod-check-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-update-me.scratchpad")));
    ui.click("mod-update-me.scratchpad");
    let dialog = ui.wait_until(|ui| {
        let d = ui.update_dialog().expect("the update dialog");
        assert!(ui.shows("mod-update"));
        d
    });
    assert_eq!(dialog.plan.to.commit, head);
    assert_eq!(
        dialog.plan.to.subject.as_deref(),
        Some("Read git, add a board")
    );
    assert!(dialog.plan.needs_consent);
    assert_eq!(dialog.action(), "Update and agree");
    for id in [
        "mod-update-perm-added-git.read",
        "mod-update-tab-added-board",
        "mod-update-consent",
        "mod-update-range",
    ] {
        assert!(ui.shows(id), "{id}");
    }
    assert_eq!(ui.mods()[0].pin.as_ref().unwrap().commit, first, "not yet");

    ui.click("mod-update-apply");
    ui.wait_until(|ui| {
        assert!(ui.update_dialog().is_none());
        let m = ui.mods()[0].clone();
        assert_eq!(m.pin.unwrap().commit, head);
        assert_eq!(m.previous.unwrap().commit, first);
        assert!(m.consent.unwrap().granted, "agreed to the new manifest");
    });

    // Roll back: the first commit asked for less, so it is agreed to again.
    ui.click("mod-more-me.scratchpad");
    ui.wait_until(|ui| assert!(ui.shows("mod-rollback-me.scratchpad")));
    ui.click("mod-rollback-me.scratchpad");
    let dialog = ui.wait_until(|ui| {
        let d = ui.update_dialog().expect("the roll back dialog");
        assert!(ui.shows("mod-update-perm-removed-git.read"));
        d
    });
    assert!(dialog.plan.rollback);
    assert_eq!(dialog.action(), "Roll back and agree");
    ui.click("mod-update-apply");
    ui.wait_until(|ui| {
        assert!(ui.update_dialog().is_none());
        let m = ui.mods()[0].clone();
        assert_eq!(m.pin.unwrap().commit, first);
        assert_eq!(m.previous.unwrap().commit, head);
        assert!(m.consent.unwrap().granted);
    });
}

/// The update dialog with a permission change, and the card with Update…,
/// offscreen, dark and light (`#[ignore]`: needs a GPU).
/// `COQO_SHOT_DIR=… cargo test -p coqo --bin coqo update_screenshots --
/// --ignored`.
#[test]
#[ignore = "needs a GPU"]
fn update_screenshots() {
    use coqo_ui::test::render_offscreen;
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut m = git_mod(Some(found(Some(12))));
    m.previous = Some(ModPin {
        commit: "0011223344556677889900112233445566778899".into(),
        committed_at: "2026-11-20T10:00:00Z".into(),
        subject: None,
    });
    let list = ModsList {
        mods: vec![m],
        lock_problem: None,
    };
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for (what, needs) in [("-consent", true), ("", false)] {
            let list = list.clone();
            let image = render_offscreen(appearance, size(900., 1000.), move |window, cx| {
                cx.new(|cx| {
                    let mut page = ModsPage::new(window, cx);
                    page.list.value = Some(list);
                    page.update = Some(update::UpdateDialog {
                        name: "Deploys".into(),
                        plan: plan(needs),
                        error: None,
                        busy: false,
                    });
                    page
                })
            })
            .expect("offscreen render");
            let path = dir.join(format!("mods-update{what}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}

#[test]
fn the_page_has_the_update_check_switch_and_toggling_writes_it() {
    use coqod::settings::workbench::MODS_CHECK_FOR_UPDATES;

    let mut ui = Ui::open();
    let on = |ui: &mut Ui| {
        ui.cx
            .read(|cx| crate::settings::get(cx).bool(MODS_CHECK_FOR_UPDATES, None))
    };
    ui.wait_until(|ui| assert!(ui.shows("mod-check-updates") && on(ui), "on by default"));
    ui.click("mod-check-updates");
    ui.wait_until(|ui| assert!(!on(ui), "off after the click"));
    ui.click("mod-check-updates");
    ui.wait_until(|ui| assert!(on(ui), "on again"));
}
