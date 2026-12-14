// SPDX-License-Identifier: Apache-2.0

//! The Pull requests place (#1231, ADR 0063): it takes over the window's
//! strip as Home does, and the inbox and the PR views open in a dock of
//! its own, never in a workspace's dock; the place keeps its tabs over a
//! worktree switch, a UI restart and an old layout that held them, is
//! shown again after a restart if it was shown, and only the user takes
//! the window out of it.

use coqo_protocol::methods::editor::RevealEvent;
use coqo_ui::dock::{
    Dock, NodeId, PaneNode, PaneTree, TabGroup, TabId, TabState,
    store::{LAYOUT_VERSION, LayoutStore as _, SidebarLayout, WorkbenchLayout},
};
use coqo_ui::gpui::Focusable as _;
use coqo_ui::serde_json::json;

use super::*;
use crate::{
    commands::{self, palette::PaletteScope},
    files::{
        context::{RevealHub, RevealRequest},
        editor as file_editor,
    },
    layout::PULL_REQUESTS_KEY,
};

impl Ui {
    /// The kinds of the tabs in the workspace's dock.
    fn workspace_kinds(&mut self) -> Vec<String> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        kinds(&mut self.cx, &dock)
    }

    /// The kinds of the tabs in the Pull requests place.
    fn place_kinds(&mut self) -> Vec<String> {
        match self.place_dock() {
            Some(dock) => kinds(&mut self.cx, &dock),
            None => Vec::new(),
        }
    }

    /// Whether the keyboard is in the Pull requests place's dock.
    fn place_has_focus(&mut self) -> bool {
        let dock = self.place_dock().expect("the place");
        self.frame(|window, cx| dock.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    /// The strip says "Pull requests" and nothing of the project, the
    /// sidebar is not drawn, and the place's dock is.
    fn assert_place_shown(&mut self) {
        assert!(self.shows_pull_requests());
        assert!(self.shows(name("pull-requests-header")));
        assert!(!self.shows(name("folder-header")));
        assert!(!self.shows(name("workspace-name")));
        assert!(!self.shows("sidebar"));
        assert!(self.place_dock().is_some());
    }

    /// The window shows its workspace: its strip, its sidebar, and no
    /// Pull requests anywhere on the strip.
    fn assert_workspace_shown(&mut self) {
        assert!(!self.shows_pull_requests());
        assert!(!self.shows(name("pull-requests-header")));
        assert!(self.shows(name("folder-header")));
        assert!(self.shows("sidebar"));
        assert!(self.place_dock().is_none());
    }

    /// No inbox or PR tab in the workspace's dock.
    fn assert_workspace_clean(&mut self) {
        let kinds = self.workspace_kinds();
        assert!(
            !kinds
                .iter()
                .any(|k| k == crate::inbox::KIND || k == crate::pr_view::KIND),
            "the workspace's dock holds {kinds:?}"
        );
    }

    fn pr_id(&mut self) -> Option<ChangeRef> {
        let view = self.pr_view()?;
        Some(self.cx.read(|cx| view.read(cx).id().clone()))
    }
}

fn kinds(cx: &mut TestAppContext, dock: &Entity<Dock>) -> Vec<String> {
    cx.read(|cx| {
        dock.read(cx)
            .tree()
            .tabs()
            .into_iter()
            .map(|t| t.kind.clone())
            .collect()
    })
}

/// The kinds of a saved layout's tabs.
fn saved_kinds(layout: &WorkbenchLayout) -> Vec<String> {
    PaneTree::from_root(layout.dock.clone())
        .tabs()
        .into_iter()
        .map(|t| t.kind.clone())
        .collect()
}

fn alert_for(id: &ChangeRef) -> Alert {
    Alert {
        id: AlertId(7),
        kind: AlertKind::NeedsYou,
        title: "CI failed".into(),
        body: None,
        workspace: None,
        session: None,
        target: Some(AlertTarget::ChangeRequest { id: id.clone() }),
        source: "inbox.ci_failed".into(),
        key: id.to_string(),
        created_at: 0,
        updated_at: 0,
        resolved_at: None,
        seq: 1,
        read: false,
        dismissed: false,
    }
}

/// A saved layout of one tab group holding `tabs` (kind, state).
fn layout_of(tabs: &[(&str, coqo_ui::serde_json::Value)]) -> WorkbenchLayout {
    WorkbenchLayout {
        version: LAYOUT_VERSION,
        sidebar: SidebarLayout {
            width: 250.,
            pane: None,
            collapsed: None,
            chats_height: None,
        },
        dock: PaneNode::Group(TabGroup {
            id: NodeId(1),
            tabs: tabs
                .iter()
                .enumerate()
                .map(|(ix, (kind, state))| TabState {
                    id: TabId(10 + ix as u64),
                    kind: (*kind).to_owned(),
                    state: state.clone(),
                    cluster: None,
                })
                .collect(),
            active: 0,
            clusters: Vec::new(),
        }),
        place_shown: false,
    }
}

#[test]
fn the_rail_button_takes_over_the_strip_and_no_workspace_tab_opens() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    let workspace = ui.workspace().unwrap();
    ui.assert_workspace_shown();
    assert!(ui.shows("status-problems"));

    ui.show_inbox();
    assert_eq!(ui.place_kinds(), vec![crate::inbox::KIND.to_owned()]);
    ui.assert_workspace_clean();
    // The strip says Pull requests only, as Home's says Home; the place's
    // dock ends with the window's controls; the status bar's workspace
    // items go quiet.
    ui.assert_place_shown();
    assert!(ui.shows("commands-button"));
    assert!(ui.shows("inbox"));
    assert!(!ui.shows("status-problems"));

    // A row opens its PR view as a tab beside the inbox's, in front, in
    // the place: one tab group, the board's.
    let id = id_of(&rows, 482);
    ui.wait_for("the row", |ui| ui.shows(row_id(&id)));
    ui.click(row_id(&id));
    ui.wait_for("the PR view", |ui| ui.pr_view().is_some());
    ui.assert_workspace_clean();
    let place = ui.place_dock().unwrap();
    let (groups, front) = ui.cx.read(|cx| {
        let d = place.read(cx);
        let front = d.active_tab().and_then(|t| d.tab(t)).map(|t| t.kind(cx));
        (d.tree().groups().len(), front)
    });
    assert_eq!(groups, 1);
    assert_eq!(front.as_deref(), Some(crate::pr_view::KIND));

    // The window's own project on the rail goes back to its worktree, as
    // leaving Home does.
    ui.click(("workspace", 0usize));
    ui.wait_for("the workspace", |ui| !ui.shows_pull_requests());
    ui.assert_workspace_shown();
    assert_eq!(ui.workspace().map(|w| w.id), Some(workspace.id));
    assert!(ui.shows("status-problems"));

    // Shown again, its tabs are back as they were.
    ui.click(name("rail-inbox"));
    ui.wait_for("the place", |ui| ui.shows_pull_requests());
    let mut kinds = ui.place_kinds();
    kinds.sort();
    assert_eq!(kinds, vec!["inbox", "pull-request"]);
    assert_eq!(ui.pr_id(), Some(id));
}

#[test]
fn an_alert_and_the_palette_show_the_place_too() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    let id = id_of(&rows, 77);
    let shell = ui.shell.clone();
    ui.frame(|window, cx| shell.update(cx, |s, cx| s.open_alert(alert_for(&id), window, cx)));
    ui.wait_for("the PR view", |ui| ui.pr_view().is_some());
    ui.assert_place_shown();
    ui.assert_workspace_clean();

    // Back to the workspace, then the palette's "Show pull requests".
    ui.cx
        .update(|cx| shell.update(cx, |s, cx| s.show_workspace(cx)));
    ui.assert_workspace_shown();
    ui.frame(|window, cx| {
        let dock = shell.read(cx).dock().clone();
        let focus = dock.read(cx).focus_handle(cx);
        let scope = PaletteScope::capture(Some(focus), dock.downgrade(), None, window, cx);
        commands::run("inbox.show", &scope, window, cx);
    });
    ui.wait_for("the place", |ui| ui.shows_pull_requests());
    ui.assert_workspace_clean();
    // The inbox is in front; the PR view is in a tab beside it.
    ui.wait_for("the inbox", |ui| ui.shows("inbox"));
    assert_eq!(ui.pr_id(), Some(id));
}

#[test]
fn a_tab_shown_in_the_workspace_leaves_the_place() {
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &board(),
    ));
    let mut ui = open_ui(&fixture);
    ui.show_inbox();
    ui.assert_place_shown();
    // A tab opened in the workspace's dock (a chat, a file, the welcome
    // tab) shows the workspace again.
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    ui.frame(|window, cx| {
        let tab = crate::welcome::new(cx);
        dock.update(cx, |d, cx| d.open_tab(tab, window, cx));
    });
    ui.wait_for("the workspace", |ui| !ui.shows_pull_requests());
    ui.assert_workspace_shown();
    assert!(
        ui.workspace_kinds()
            .contains(&crate::welcome::KIND.to_owned())
    );
    // The rail's button shows the place again.
    ui.click(name("rail-inbox"));
    ui.wait_for("the place", |ui| ui.shows("inbox"));
    ui.assert_place_shown();
}

#[test]
fn switching_worktree_and_back_keeps_the_place_and_its_tabs() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let other = fixture.folder("web-storefront");
    let other = fixture.daemon.open(&other);
    let mut ui = open_ui(&fixture);
    let first = ui.workspace().unwrap();
    let shell = ui.shell.clone();
    let id = id_of(&rows, 1290);
    ui.frame(|window, cx| shell.update(cx, |s, cx| s.open_change_request(id.clone(), window, cx)));
    ui.wait_for("the PR view", |ui| ui.pr_view().is_some());

    // Another workspace (as a row's Open project does): the window shows it.
    let workspaces = ui.cx.read(|cx| shell.read(cx).workspaces().clone());
    let to = other.id.clone();
    ui.cx
        .update(|cx| workspaces.update(cx, |w, cx| w.switch_to(to, cx)));
    ui.wait_for("the other workspace", |ui| {
        ui.workspace().is_some_and(|w| w.id == other.id)
    });
    ui.assert_workspace_shown();
    ui.assert_workspace_clean();

    // Back to Pull requests: the same PR, not a new one beside it.
    ui.click(name("rail-inbox"));
    ui.wait_for("the place", |ui| ui.shows_pull_requests());
    assert_eq!(ui.pr_id(), Some(id.clone()));
    let mut kinds = ui.place_kinds();
    kinds.sort();
    assert_eq!(kinds, vec!["inbox", "pull-request"]);

    // And back to the first workspace.
    let to = first.id.clone();
    ui.cx
        .update(|cx| workspaces.update(cx, |w, cx| w.switch_to(to, cx)));
    ui.wait_for("the first workspace", |ui| {
        ui.workspace().is_some_and(|w| w.id == first.id)
    });
    ui.assert_workspace_shown();
    ui.assert_workspace_clean();
    ui.click(name("rail-inbox"));
    ui.wait_for("the place", |ui| ui.shows_pull_requests());
    assert_eq!(ui.pr_id(), Some(id));
}

#[test]
fn a_folder_given_at_start_leaves_the_restored_place() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let store = MemoryLayoutStore::default();
    {
        let mut ui = open_ui_with(&fixture, store.clone());
        ui.show_inbox();
        ui.assert_place_shown();
        let shell = ui.shell.clone();
        ui.cx.update(|cx| shell.update(cx, |s, cx| s.save_now(cx)));
        assert!(store.load(PULL_REQUESTS_KEY).unwrap().unwrap().place_shown);
    }
    assert!(store.load(PULL_REQUESTS_KEY).unwrap().unwrap().place_shown);

    // Shown at quit, a folder given at start: the folder is shown.
    let mut ui = open_ui_with(&fixture, store.clone());
    ui.assert_workspace_shown();
    ui.assert_workspace_clean();
    // The place's tabs are kept; its layout says it isn't shown now.
    assert!(!store.load(PULL_REQUESTS_KEY).unwrap().unwrap().place_shown);
}

#[test]
fn the_place_is_shown_again_after_a_restart_if_it_was() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let store = MemoryLayoutStore::default();
    let id = id_of(&rows, 470);
    fixture.daemon.open(&fixture.project);
    let saved = |store: &MemoryLayoutStore| store.load(PULL_REQUESTS_KEY).unwrap().expect("saved");
    {
        let mut ui = open_ui_with(&fixture, store.clone());
        ui.show_inbox();
        let shell = ui.shell.clone();
        let open = id.clone();
        ui.frame(|window, cx| shell.update(cx, |s, cx| s.open_change_request(open, window, cx)));
        ui.wait_for("the PR view", |ui| ui.pr_view().is_some());
        ui.cx.update(|cx| shell.update(cx, |s, cx| s.save_now(cx)));
    }
    // Saved as the user's, not under a workspace, and that it was shown.
    let layout = saved(&store);
    assert_eq!(saved_kinds(&layout), vec!["inbox", "pull-request"]);
    assert!(layout.place_shown);

    // Shown at quit: shown again, with its tabs and the keyboard, and the
    // workspace that opens behind it doesn't take the window.
    {
        let mut ui = restart_ui_with(&fixture, store.clone());
        ui.assert_place_shown();
        ui.assert_workspace_clean();
        assert_eq!(ui.pr_id(), Some(id.clone()));
        assert!(ui.tab().is_some());
        assert!(ui.place_has_focus());
        // Left for the workspace: saved so at once, its tabs kept.
        let shell = ui.shell.clone();
        ui.cx
            .update(|cx| shell.update(cx, |s, cx| s.show_workspace(cx)));
        let layout = saved(&store);
        assert!(!layout.place_shown);
        assert_eq!(saved_kinds(&layout), vec!["inbox", "pull-request"]);
    }

    // Not shown at quit: the window starts on its workspace; the first
    // click brings the place back with its tabs.
    let mut ui = open_ui_with(&fixture, store);
    ui.assert_workspace_shown();
    ui.click(name("rail-inbox"));
    ui.wait_for("the PR view", |ui| ui.pr_view().is_some());
    assert_eq!(ui.pr_id(), Some(id));
    assert!(ui.tab().is_some());
}

#[test]
fn an_agents_reveal_waits_in_the_workspace_and_the_place_stays() {
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &board(),
    ));
    let mut ui = open_ui(&fixture);
    ui.show_inbox();
    ui.assert_place_shown();
    assert!(ui.place_has_focus());
    let workspace = ui.workspace().unwrap();
    let root = workspace.roots[0].id;

    // An agent's `editor/reveal`, as the hub routes it to this window: the
    // file opens in the workspace's dock, and the window and the keyboard
    // stay with the PR the user reads.
    let window = ui.window;
    ui.cx.update(|cx| {
        let hub = RevealHub::global(cx).expect("the reveal hub");
        hub.update(cx, |_, cx| {
            cx.emit(RevealRequest {
                window,
                event: RevealEvent {
                    workspace: workspace.id.clone(),
                    root,
                    path: "README.md".into(),
                    range: None,
                    session: Some("agent-1".into()),
                },
            })
        });
    });
    ui.cx.run_until_parked();
    ui.assert_place_shown();
    assert!(ui.shows("inbox"));
    assert!(ui.place_has_focus());
    assert_eq!(ui.workspace_kinds(), vec![file_editor::KIND.to_owned()]);

    // The user opens it (a tool row's path in a chat, say): the window goes
    // to the workspace, where the agent's tab is, not a second one.
    let readme = fixture
        .project
        .join("README.md")
        .to_string_lossy()
        .into_owned();
    ui.frame(|window, cx| {
        window.dispatch_action(
            Box::new(crate::chat::OpenLocation {
                path: readme,
                line: None,
                end: None,
            }),
            cx,
        )
    });
    ui.wait_for("the workspace", |ui| !ui.shows_pull_requests());
    ui.assert_workspace_shown();
    assert_eq!(ui.workspace_kinds(), vec![file_editor::KIND.to_owned()]);
}

#[test]
fn an_old_layouts_inbox_and_pr_tabs_move_into_the_place() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    // The workspace the window opens, and a layout saved before #1231:
    // the inbox and two PR views among its tabs. One of those is in the
    // place's layout already.
    let workspace = fixture.daemon.open(&fixture.project);
    let (a, b) = (id_of(&rows, 482), id_of(&rows, 1290));
    let store = MemoryLayoutStore::default();
    store
        .save(
            &workspace.id.0,
            &layout_of(&[
                ("inbox", coqo_ui::serde_json::Value::Null),
                ("pull-request", json!({ "id": a })),
                ("welcome", coqo_ui::serde_json::Value::Null),
                ("pull-request", json!({ "id": b })),
            ]),
        )
        .unwrap();
    store
        .save(
            PULL_REQUESTS_KEY,
            &layout_of(&[("pull-request", json!({ "id": b }))]),
        )
        .unwrap();
    let mut ui = open_ui_with(&fixture, store.clone());
    // The workspace keeps its own tab, and the window shows it; the others
    // went into the place's layout, none doubled.
    ui.wait_for("the workspace's layout", |ui| {
        ui.workspace_kinds() == vec!["welcome"]
    });
    ui.assert_workspace_shown();
    let place = store.load(PULL_REQUESTS_KEY).unwrap().unwrap();
    let mut kinds = saved_kinds(&place);
    kinds.sort();
    assert_eq!(kinds, vec!["inbox", "pull-request", "pull-request"]);
    assert!(!place.place_shown);
    // The workspace's layout is saved without them.
    let shell = ui.shell.clone();
    ui.cx.update(|cx| shell.update(cx, |s, cx| s.save_now(cx)));
    let saved = store.load(&workspace.id.0).unwrap().unwrap();
    assert!(
        saved_kinds(&saved)
            .iter()
            .all(|k| k != "inbox" && k != "pull-request")
    );
    // Shown, the place has them.
    ui.click(name("rail-inbox"));
    ui.wait_for("the place", |ui| ui.shows_pull_requests());
    let mut kinds = ui.place_kinds();
    kinds.sort();
    assert_eq!(kinds, vec!["inbox", "pull-request", "pull-request"]);
}

/// Renders the Pull requests place offscreen, for comparison with the
/// board (Strip-PR, its strip styled as Strip-B2): shown with the inbox and
/// two PR views at 1440 × 900 and 900 × 600, and a worktree shown, its
/// strip with no Pull requests item. Needs a GPU:
/// `COQO_SHOT_DIR=<dir> cargo test -p coqo --bin coqo -- --ignored pull_requests_screenshots`.
#[test]
#[ignore = "needs a GPU; run manually"]
fn pull_requests_screenshots() {
    use coqo_protocol::methods::{
        git::{Worktree, WorktreesResult},
        workspace::{ProjectInfo, WorkspaceId, WorkspaceRoot},
    };
    use coqo_ui::test::render_offscreen;

    const MAIN: &str = "/home/you/code/checkout-service";
    let worktree = |ix: i64, name: &str, path: &str| WorkspaceInfo {
        id: WorkspaceId(format!("ws-{ix}")),
        name: name.into(),
        roots: vec![WorkspaceRoot {
            id: RootId(0),
            path: path.into(),
            name: name.into(),
        }],
        created_at: ix,
        last_opened_at: ix,
        open: true,
        project: Some(ProjectInfo::from_common_dir(&format!("{MAIN}/.git"))),
        rail_position: None,
        home: false,
        color: None,
        icon: None,
    };
    let branches = ["main", "feature/volume-discount", "fix-flaky-it"];
    let known: Vec<WorkspaceInfo> = branches
        .iter()
        .enumerate()
        .map(|(ix, b)| {
            let (name, path) = if ix == 0 {
                ("checkout-service".to_owned(), MAIN.to_owned())
            } else {
                let name = b.replace('/', "-");
                let path = format!("{MAIN}-worktrees/{name}");
                (name, path)
            };
            worktree(ix as i64, &name, &path)
        })
        .collect();
    let list = WorktreesResult {
        worktrees: known
            .iter()
            .zip(branches)
            .enumerate()
            .map(|(ix, (w, b))| Worktree {
                path: w.roots[0].path.clone(),
                branch: Some(b.into()),
                head: Some("4f1c2ab".into()),
                main: ix == 0,
                locked: false,
                lock_reason: None,
                lock_pid_alive: false,
                prunable: false,
                changes: Some(if ix == 0 { 0 } else { 3 }),
            })
            .collect(),
        worktrees_dir: format!("{MAIN}-worktrees"),
    };
    let rows = board();
    let snapshot = snapshot(vec![account("github.com", AccountState::Ok)], &rows);
    let opened = [id_of(&rows, 482), id_of(&rows, 1290)];
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (shot, (w, h), shown) in [
        ("shown", (1440., 900.), true),
        ("worktree", (1440., 900.), false),
        ("small", (900., 600.), true),
    ] {
        for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
            let (known, list, snapshot, opened) = (
                known.clone(),
                list.clone(),
                snapshot.clone(),
                opened.clone(),
            );
            let image = render_offscreen(appearance, size(w, h), move |window, cx| {
                workspace::init(None, cx);
                crate::shell::init(cx);
                Inbox::global(cx)
                    .unwrap()
                    .update(cx, |i, cx| i.set_for_tests(snapshot, cx));
                crate::workspace::KnownWorkspaces::global(cx)
                    .unwrap()
                    .update(cx, |k, cx| k.set_for_tests(known.clone(), cx));
                let store = Rc::new(MemoryLayoutStore::default());
                cx.new(|cx| {
                    let mut shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                    let current = known[1].clone();
                    shell
                        .workspaces()
                        .clone()
                        .update(cx, |w, cx| w.set_current_for_tests(current, cx));
                    shell
                        .switcher()
                        .clone()
                        .update(cx, |s, cx| s.set_for_tests(list, false, cx));
                    shell.show_inbox(window, cx);
                    // The PR views open beside the inbox in its tab strip;
                    // then the inbox in front, as on the board.
                    let dock = shell.place_dock().unwrap().clone();
                    for id in opened {
                        crate::pr_view::open(&dock, id, window, cx);
                    }
                    dock.update(cx, |d, cx| {
                        let inbox = d
                            .find_tab(crate::inbox::KIND, crate::inbox::KIND, cx)
                            .unwrap();
                        d.activate_tab(inbox, window, cx);
                    });
                    if !shown {
                        shell.show_workspace(cx);
                    }
                    shell
                })
            })
            .expect("offscreen render");
            let path = dir.join(format!("pull-requests-{shot}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}
