// SPDX-License-Identifier: Apache-2.0

//! A mod's proposed edits in the workbench (#939): Coqo's own alert for a
//! proposal made outside a click opens its review tab; the diff's sides
//! are the file now and the proposal; Accept writes, Reject doesn't; a file
//! changed since makes it stale, which says which; one made for a click
//! opens through the mod's `open_proposal`, with no alert; and a saved tab
//! restores in every state.

use coqo_protocol::methods::alerts::{Alert, AlertTarget};
use coqo_protocol::methods::git::FileChange;
use coqo_protocol::methods::mods::{
    ModProposal, ModState, ProposalDetail, ProposalFile as WireFile, ProposalId, ProposalStatus,
    ProposalTexts,
};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_ui::{
    dock::{AnyTab, Dock, PaneNode},
    gpui::{AppContext as _, Entity},
};
use serde_json::{Value, json};

use super::{ID, MANIFEST, Ui, notes_script};
use crate::alerts::AlertCenter;
use crate::mods::proposal::{self, ProposalTab};

/// The mod's folder with `script`, its manifest granting `edits.propose`.
fn proposing_mod(ui: &mut Ui, script: &Value) -> std::path::PathBuf {
    let dir = ui.mod_folder(script);
    let manifest = MANIFEST.replace(
        r#"coqo = ["workspace.read"]"#,
        r#"coqo = ["workspace.read", "edits.propose"]"#,
    );
    assert_ne!(manifest, MANIFEST);
    std::fs::write(dir.join("coqo-mod.toml"), manifest).unwrap();
    dir
}

/// `mod/proposeEdit`'s params: `src/lib.rs` changed, `NOTES.md` new.
fn edit(ui: &mut Ui) -> Value {
    let (workspace, _) = ui.workspace().unwrap();
    json!({
        "workspace": workspace,
        "title": "Document f",
        "files": [
            { "path": "src/lib.rs", "text": "/// Does f.\npub fn f() {}\n" },
            { "path": "NOTES.md", "text": "# Notes\n" },
        ],
    })
}

/// The proposal alerts the window knows.
fn proposal_alerts(ui: &mut Ui) -> Vec<Alert> {
    ui.cx.read(|cx| {
        AlertCenter::global(cx)
            .map(|c| {
                c.read(cx)
                    .alerts()
                    .into_iter()
                    .filter(|a| a.source == "mods.proposal")
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// Install a mod that proposes [`edit`] once it runs, and wait for the
/// alert.
fn proposed(ui: &mut Ui) -> (std::path::PathBuf, Alert) {
    let mut script = notes_script();
    script["propose"] = edit(ui);
    let dir = proposing_mod(ui, &script);
    ui.install(&dir);
    let alert = ui.wait_until(|ui| {
        let alerts = proposal_alerts(ui);
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        alerts[0].clone()
    });
    (dir, alert)
}

fn open_alert(ui: &mut Ui, alert: Alert) {
    let shell = ui.shell.clone();
    ui.frame(|window, cx| shell.update(cx, |s, cx| s.open_alert(alert, window, cx)));
}

/// The active tab, a proposal's, once it shows its diff.
fn open_review(ui: &mut Ui) -> Entity<ProposalTab> {
    ui.wait_until(|ui| {
        let tab = ui
            .active_tab()
            .and_then(|t| t.downcast::<ProposalTab>())
            .expect("a proposal tab");
        let loaded = ui.cx.read(|cx| {
            tab.read(cx)
                .view()
                .is_some_and(|v| v.read(cx).loaded_count() == 2)
        });
        assert!(loaded, "the diff of both files");
        assert!(ui.shows_in("proposal-diff", "proposal-accept"));
        tab
    })
}

fn status(ui: &mut Ui, tab: &Entity<ProposalTab>) -> Option<ProposalStatus> {
    ui.cx.read(|cx| tab.read(cx).status())
}

fn read(ui: &Ui, path: &str) -> Option<String> {
    std::fs::read_to_string(ui.fixture.project.join(path)).ok()
}

#[test]
fn the_alert_opens_the_review_and_accept_writes_it() {
    let mut ui = Ui::open();
    let (_, alert) = proposed(&mut ui);
    assert_eq!(alert.title, "Notes proposes a change to 2 files");
    let Some(AlertTarget::ModProposal { mod_id, proposal }) = alert.target.clone() else {
        panic!("a proposal alert: {alert:?}");
    };
    assert_eq!(mod_id, ID);

    open_alert(&mut ui, alert);
    let tab = open_review(&mut ui);
    ui.cx.read(|cx| {
        let tab_ = tab.read(cx);
        assert_eq!(tab_.id(), &proposal);
        assert_eq!(AnyTab::new(tab.clone()).title(cx), "Notes: Document f");
        assert_eq!(
            AnyTab::new(tab.clone()).save(cx),
            json!({ "proposal": proposal.0 })
        );
        let view = tab_.view().unwrap().read(cx);
        let changes: Vec<(&str, FileChange)> = view
            .files()
            .iter()
            .map(|f| (f.path.as_str(), f.change))
            .collect();
        assert_eq!(
            changes,
            [
                ("src/lib.rs", FileChange::Modified),
                ("NOTES.md", FileChange::Added)
            ]
        );
        // Old: the file now; new: the proposal.
        let lib = view.file_diff("src/lib.rs").unwrap();
        let lines: Vec<(Option<u32>, Option<u32>, &str)> = lib.hunks[0]
            .lines
            .iter()
            .map(|l| (l.old_line, l.new_line, l.text.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                (None, Some(1), "/// Does f."),
                (Some(1), Some(2), "pub fn f() {}"),
            ]
        );
    });
    assert_eq!(read(&ui, "src/lib.rs").as_deref(), Some("pub fn f() {}\n"));
    assert_eq!(read(&ui, "NOTES.md"), None);

    // Opening it again shows the same tab.
    let count = ui.tab_count();
    let dock = ui.dock();
    ui.in_window(|window, cx| proposal::open(&dock, proposal.clone(), window, cx));
    assert_eq!(ui.tab_count(), count);

    ui.click_in("proposal-diff", "proposal-accept");
    ui.wait_until(|ui| {
        assert_eq!(status(ui, &tab), Some(ProposalStatus::Accepted));
        assert!(ui.shows_in("proposal", "proposal-closed"));
    });
    assert!(!ui.shows("proposal-accept"));
    assert_eq!(
        read(&ui, "src/lib.rs").as_deref(),
        Some("/// Does f.\npub fn f() {}\n")
    );
    assert_eq!(read(&ui, "NOTES.md").as_deref(), Some("# Notes\n"));
    // The alert is resolved.
    ui.wait_until(|ui| {
        let alerts = proposal_alerts(ui);
        assert!(alerts.iter().all(|a| a.resolved_at.is_some()), "{alerts:?}");
    });
}

#[test]
fn reject_writes_nothing_and_a_changed_file_makes_it_stale() {
    let mut ui = Ui::open();
    let (_, alert) = proposed(&mut ui);
    open_alert(&mut ui, alert);
    let first = open_review(&mut ui);
    ui.click_in("proposal-diff", "proposal-reject");
    ui.wait_until(|ui| {
        assert_eq!(status(ui, &first), Some(ProposalStatus::Rejected));
        assert!(ui.shows_in("proposal", "proposal-message"));
    });
    assert_eq!(read(&ui, "src/lib.rs").as_deref(), Some("pub fn f() {}\n"));
    assert_eq!(read(&ui, "NOTES.md"), None);

    // The next process proposes again; the file changes before Accept.
    ui.restart();
    let alert = ui.wait_until(|ui| {
        let alerts = proposal_alerts(ui);
        let open: Vec<Alert> = alerts
            .into_iter()
            .filter(|a| a.resolved_at.is_none())
            .collect();
        assert_eq!(open.len(), 1, "{open:?}");
        open[0].clone()
    });
    open_alert(&mut ui, alert);
    let second = open_review(&mut ui);
    assert_ne!(second.entity_id(), first.entity_id());
    std::fs::write(ui.fixture.project.join("src/lib.rs"), "pub fn g() {}\n").unwrap();
    ui.click_in("proposal-diff", "proposal-accept");
    ui.wait_until(|ui| {
        assert_eq!(status(ui, &second), Some(ProposalStatus::Stale));
        assert!(ui.shows_in("proposal", "proposal-changed"));
    });
    assert_eq!(read(&ui, "src/lib.rs").as_deref(), Some("pub fn g() {}\n"));
    assert_eq!(read(&ui, "NOTES.md"), None);
    let changed = ui.cx.read(|cx| second.read(cx).changed_files());
    assert_eq!(changed, ["src/lib.rs"]);
}

#[test]
fn a_proposal_for_a_click_opens_through_the_mod_without_an_alert() {
    let mut ui = Ui::open();
    let mut script = notes_script();
    script["propose_on"] = json!({ "open-main": edit(&mut ui) });
    let dir = proposing_mod(&mut ui, &script);
    ui.install(&dir);
    ui.wait_until(|ui| assert_eq!(ui.mod_state(), Some(ModState::Running)));
    ui.show_pane();
    ui.click_in("mod-pane-me.notes-recent", "mv-row-0.0");
    let tab = open_review(&mut ui);
    assert_eq!(status(&mut ui, &tab), Some(ProposalStatus::Open));
    assert!(proposal_alerts(&mut ui).is_empty());
}

#[test]
fn a_saved_review_restores_in_every_state() {
    let mut ui = Ui::open();
    let (_, alert) = proposed(&mut ui);
    open_alert(&mut ui, alert);
    let tab = open_review(&mut ui);
    let id = ui.cx.read(|cx| tab.read(cx).id().clone());
    let dock = ui.dock();
    let layout = ui.cx.read(|cx| dock.read(cx).snapshot(cx));
    let restore = |ui: &mut Ui, layout: &PaneNode| -> Entity<ProposalTab> {
        let layout = layout.clone();
        let key = proposal::key(&id);
        ui.in_window(|window, cx| {
            let dock = cx.new(|cx| Dock::restore(layout, window, cx));
            let dock = dock.read(cx);
            let tab = dock.find_tab(proposal::KIND, &key, cx).expect("restored");
            dock.tab(tab)
                .unwrap()
                .downcast::<ProposalTab>()
                .expect("a proposal tab")
        })
    };

    // Open: the diff again.
    let open = restore(&mut ui, &layout);
    ui.wait_until(|ui| {
        assert_eq!(status(ui, &open), Some(ProposalStatus::Open));
        assert!(ui.cx.read(|cx| open.read(cx).view().is_some()));
    });

    // Withdrawn when the mod is turned off: both tabs say so, and so does
    // a restored one.
    ui.disable();
    ui.wait_until(|ui| {
        for t in [&tab, &open] {
            assert_eq!(status(ui, t), Some(ProposalStatus::Withdrawn));
            assert!(ui.cx.read(|cx| t.read(cx).view().is_none()));
        }
    });
    let withdrawn = restore(&mut ui, &layout);
    ui.wait_until(|ui| assert_eq!(status(ui, &withdrawn), Some(ProposalStatus::Withdrawn)));

    // Gone: what a restarted daemon answers for any proposal it had.
    let gone = ProposalId("p-0000000000000000".into());
    let missing = ui.in_window(|window, cx| cx.new(|cx| ProposalTab::new(gone, window, cx)));
    ui.wait_until(|ui| {
        assert!(ui.cx.read(|cx| missing.read(cx).is_missing()));
        assert_eq!(status(ui, &missing), None);
    });
    let saved = ui.cx.read(|cx| AnyTab::new(missing.clone()).save(cx));
    assert_eq!(saved, json!({ "proposal": "p-0000000000000000" }));
}

#[test]
fn accepted_rejected_and_stale_reviews_restore_closed() {
    let mut ui = Ui::open();
    let mut script = notes_script();
    script["propose"] = edit(&mut ui);
    let dir = proposing_mod(&mut ui, &script);
    ui.install(&dir);
    // Each restart proposes once more: three proposals.
    let mut ids = Vec::new();
    for n in 1..=3 {
        if n > 1 {
            ui.restart();
        }
        let alert = ui.wait_until(|ui| {
            let alerts = proposal_alerts(ui);
            assert_eq!(alerts.len(), n, "{alerts:?}");
            alerts
                .into_iter()
                .find(|a| match &a.target {
                    Some(AlertTarget::ModProposal { proposal, .. }) => !ids.contains(proposal),
                    _ => false,
                })
                .expect("the new one")
        });
        let Some(AlertTarget::ModProposal { proposal, .. }) = alert.target else {
            unreachable!()
        };
        ids.push(proposal);
    }
    let dock = ui.dock();
    let tabs: Vec<Entity<ProposalTab>> = ids
        .iter()
        .map(|id| {
            let id = id.clone();
            ui.in_window(|window, cx| proposal::open(&dock, id, window, cx).unwrap())
        })
        .collect();
    ui.wait_until(|ui| {
        for t in &tabs {
            assert_eq!(status(ui, t), Some(ProposalStatus::Open));
        }
    });
    ui.in_window(|window, cx| {
        tabs[0].update(cx, |t, cx| t.resolve(false, window, cx));
    });
    ui.wait_until(|ui| assert_eq!(status(ui, &tabs[0]), Some(ProposalStatus::Rejected)));
    std::fs::write(ui.fixture.project.join("NOTES.md"), "# Mine\n").unwrap();
    ui.in_window(|window, cx| {
        tabs[1].update(cx, |t, cx| t.resolve(true, window, cx));
    });
    ui.wait_until(|ui| assert_eq!(status(ui, &tabs[1]), Some(ProposalStatus::Stale)));
    std::fs::remove_file(ui.fixture.project.join("NOTES.md")).unwrap();
    ui.in_window(|window, cx| {
        tabs[2].update(cx, |t, cx| t.resolve(true, window, cx));
    });
    ui.wait_until(|ui| assert_eq!(status(ui, &tabs[2]), Some(ProposalStatus::Accepted)));

    let layout = ui.cx.read(|cx| dock.read(cx).snapshot(cx));
    let restored: Vec<Entity<ProposalTab>> = ui.in_window(|window, cx| {
        let dock = cx.new(|cx| Dock::restore(layout, window, cx));
        let dock = dock.read(cx);
        ids.iter()
            .map(|id| {
                let tab = dock
                    .find_tab(proposal::KIND, &proposal::key(id), cx)
                    .expect("restored");
                dock.tab(tab)
                    .unwrap()
                    .downcast::<ProposalTab>()
                    .expect("a proposal tab")
            })
            .collect()
    });
    ui.wait_until(|ui| {
        let states: Vec<Option<ProposalStatus>> = restored.iter().map(|t| status(ui, t)).collect();
        assert_eq!(
            states,
            [
                Some(ProposalStatus::Rejected),
                Some(ProposalStatus::Stale),
                Some(ProposalStatus::Accepted),
            ]
        );
        for t in &restored {
            assert!(ui.cx.read(|cx| t.read(cx).view().is_none()));
        }
    });
}

/// A proposal of mod "Tickets": `src/upload.rs` changed (`changed` marks
/// it changed since), `docs/tickets/T-412.md` new.
pub(super) fn sample(status: ProposalStatus, changed: bool) -> ProposalDetail {
    let file = |path: &str, create: bool, changed: bool| WireFile {
        root: RootId(0),
        path: path.into(),
        delete: false,
        create,
        changed,
    };
    let old = "use std::time::Duration;\n\n\
        pub async fn upload(chunk: &[u8]) -> Result<(), Error> {\n\
        \x20   let mut tries = 0;\n\
        \x20   loop {\n\
        \x20       match send(chunk).await {\n\
        \x20           Ok(()) => return Ok(()),\n\
        \x20           Err(e) if tries < 3 => {\n\
        \x20               tries += 1;\n\
        \x20               tokio::time::sleep(Duration::from_millis(100)).await;\n\
        \x20           }\n\
        \x20           Err(e) => return Err(e),\n\
        \x20       }\n\
        \x20   }\n\
        }\n";
    let new = "use std::time::Duration;\n\n\
        /// Retries a failed chunk with backoff (T-412).\n\
        pub async fn upload(chunk: &[u8]) -> Result<(), Error> {\n\
        \x20   let mut tries = 0;\n\
        \x20   loop {\n\
        \x20       match send(chunk).await {\n\
        \x20           Ok(()) => return Ok(()),\n\
        \x20           Err(e) if e.is_transient() && tries < 5 => {\n\
        \x20               tries += 1;\n\
        \x20               tokio::time::sleep(Duration::from_millis(100 << tries)).await;\n\
        \x20           }\n\
        \x20           Err(e) => return Err(e),\n\
        \x20       }\n\
        \x20   }\n\
        }\n";
    ProposalDetail {
        proposal: ModProposal {
            id: ProposalId("p-5e568c44a91760ee".into()),
            mod_id: "acme.tickets".into(),
            mod_name: "Tickets".into(),
            workspace: WorkspaceId("w-1".into()),
            title: "Retry flaky uploads (T-412)".into(),
            status,
            files: vec![
                file("src/upload.rs", false, changed),
                file("docs/tickets/T-412.md", true, false),
            ],
        },
        texts: if status == ProposalStatus::Open {
            vec![
                ProposalTexts {
                    current: Some(old.into()),
                    proposed: Some(new.into()),
                    error: None,
                },
                ProposalTexts {
                    current: None,
                    proposed: Some(
                        "# T-412: flaky uploads\n\nTransient errors retry five times, backing off.\n"
                            .into(),
                    ),
                    error: None,
                },
            ]
        } else {
            vec![]
        },
    }
}

#[test]
fn a_read_that_answers_after_the_resolve_doesnt_reopen_it() {
    let mut ui = Ui::open();
    let id = ProposalId("p-0000000000000000".into());
    let tab = ui.in_window(|window, cx| cx.new(|cx| ProposalTab::new(id, window, cx)));
    ui.in_window(|window, cx| {
        tab.update(cx, |t, cx| {
            t.apply_for_tests(sample(ProposalStatus::Open, false), window, cx);
            assert!(t.view().is_some());
            t.apply_for_tests(sample(ProposalStatus::Stale, true), window, cx);
            // An older read, answered late.
            t.apply_for_tests(sample(ProposalStatus::Open, false), window, cx);
        })
    });
    assert_eq!(status(&mut ui, &tab), Some(ProposalStatus::Stale));
    let (view, changed) = ui.cx.read(|cx| {
        let t = tab.read(cx);
        (t.view().is_some(), t.changed_files())
    });
    assert!(!view);
    assert_eq!(changed, ["src/upload.rs"]);
}

#[test]
#[ignore = "needs a GPU"]
fn proposal_screenshots() {
    use coqo_ui::{Appearance, dock::store::MemoryLayoutStore, gpui::size, test::render_offscreen};
    use std::rc::Rc;

    use crate::shell::{DEFAULT_WORKSPACE, Shell};

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for stale in [false, true] {
            let image = render_offscreen(appearance, size(1440., 900.), move |window, cx| {
                crate::shell::init(cx);
                let store = Rc::new(MemoryLayoutStore::default());
                let shell = cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx));
                let dock = shell.read(cx).dock().clone();
                let detail = sample(ProposalStatus::Open, stale);
                let tab = cx.new(|cx| ProposalTab::new(detail.proposal.id.clone(), window, cx));
                tab.update(cx, |t, cx| {
                    t.apply_for_tests(detail, window, cx);
                    if stale {
                        t.apply_for_tests(sample(ProposalStatus::Stale, true), window, cx);
                    }
                });
                dock.update(cx, |d, cx| d.open_tab(AnyTab::new(tab), window, cx));
                shell
            })
            .expect("offscreen render");
            let what = if stale { "stale" } else { "review" };
            let path = dir.join(format!("mods-proposal-{what}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}
