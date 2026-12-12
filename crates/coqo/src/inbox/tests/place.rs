// SPDX-License-Identifier: Apache-2.0

//! The Pull requests place (#1231, ADR 0063): the inbox and the PR views
//! open in a dock of their own on the worktree strip, never in a
//! workspace's dock; the place keeps its tabs over a worktree switch, a UI
//! restart and an old layout that held them, comes back after a restart as
//! it stood, and only the user takes the window out of it.

use coqo_protocol::methods::editor::RevealEvent;
use coqo_ui::dock::{
    Dock, NodeId, PaneNode, PaneTree, TabGroup, TabId, TabState,
    store::{LAYOUT_VERSION, LayoutStore as _, PlaceState, SidebarLayout, WorkbenchLayout},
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
    workspace::PullRequests,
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

    fn place(&mut self) -> PullRequests {
        let shell = self.shell.clone();
        self.cx
            .read(|cx| shell.read(cx).workspaces().read(cx).pull_requests())
    }

    /// Whether the keyboard is in the Pull requests place's dock.
    fn place_has_focus(&mut self) -> bool {
        let dock = self.place_dock().expect("the place");
        self.frame(|window, cx| dock.read(cx).focus_handle(cx).contains_focused(window, cx))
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
        place: None,
    }
}

#[test]
fn the_rail_button_shows_the_place_and_no_workspace_tab_opens() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let mut ui = open_ui(&fixture);
    assert_eq!(ui.place(), PullRequests::Closed);
    assert!(!ui.shows(name("pull-requests-item")));
    assert!(ui.shows("sidebar"));
    assert!(ui.shows("status-problems"));

    ui.show_inbox();
    assert!(ui.shows_pull_requests());
    assert_eq!(ui.place_kinds(), vec![crate::inbox::KIND.to_owned()]);
    ui.assert_workspace_clean();
    // The strip has the item, the sidebar is not drawn and the place's
    // dock ends with the window's controls.
    assert!(ui.shows(name("pull-requests-item")));
    assert!(ui.shows(name("pull-requests-close")));
    assert!(!ui.shows("sidebar"));
    assert!(ui.shows("command-search"));
    assert!(ui.shows("inbox"));
    // The status bar's workspace items go quiet.
    assert!(!ui.shows("status-problems"));

    // A row opens its PR view as a tab beside the inbox's, in the place:
    // one tab group, the board's.
    let id = id_of(&rows, 482);
    ui.wait_for("the row", |ui| ui.shows(row_id(&id)));
    ui.click(row_id(&id));
    ui.wait_for("the PR view", |ui| ui.pr_view().is_some());
    ui.assert_workspace_clean();
    let place = ui.place_dock().unwrap();
    assert_eq!(ui.cx.read(|cx| place.read(cx).tree().groups().len()), 1);

    // The project's worktree on the strip (here a folder's header, a click
    // on the rail's project) or the cross go back to the workspace.
    ui.click(name("pull-requests-close"));
    assert_eq!(ui.place(), PullRequests::Closed);
    assert!(!ui.shows(name("pull-requests-item")));
    assert!(ui.shows("sidebar"));
    assert!(ui.shows("status-problems"));
    assert!(ui.place_dock().is_none());

    // Reopened, its tabs are back as they were.
    ui.click(name("rail-inbox"));
    ui.wait_for("the place", |ui| ui.shows("inbox"));
    let mut kinds = ui.place_kinds();
    kinds.sort();
    assert_eq!(kinds, vec!["inbox", "pull-request"]);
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
    assert!(ui.shows_pull_requests());
    ui.assert_workspace_clean();

    // Back to the workspace (the rail's project), then the palette's
    // "Show pull requests".
    ui.cx
        .update(|cx| shell.update(cx, |s, cx| s.show_workspace(cx)));
    assert!(!ui.shows_pull_requests());
    assert!(ui.shows(name("pull-requests-item")));
    ui.frame(|window, cx| {
        let dock = shell.read(cx).dock().clone();
        let focus = dock.read(cx).focus_handle(cx);
        let scope = PaletteScope::capture(Some(focus), dock.downgrade(), None, window, cx);
        commands::run("inbox.show", &scope, window, cx);
    });
    ui.wait_for("the place", |ui| ui.shows_pull_requests());
    ui.assert_workspace_clean();
    // The inbox is in front; the PR view stays open in a tab beside it.
    ui.wait_for("the inbox", |ui| ui.shows("inbox"));
    assert!(ui.pr_view().is_some());
}

#[test]
fn a_tab_shown_in_the_workspace_leaves_the_place() {
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &board(),
    ));
    let mut ui = open_ui(&fixture);
    ui.show_inbox();
    assert!(ui.shows_pull_requests());
    // The agents overview (a workspace tab, as a chat or a file) shows the
    // workspace again; Pull requests stays on the strip.
    let shell = ui.shell.clone();
    ui.frame(|window, cx| shell.update(cx, |s, cx| s.show_agents(window, cx)));
    ui.wait_for("the workspace", |ui| !ui.shows_pull_requests());
    assert_eq!(ui.place(), PullRequests::Open);
    assert!(
        ui.workspace_kinds()
            .contains(&crate::agents::KIND.to_owned())
    );
    assert!(ui.shows(name("pull-requests-item")));
    assert!(ui.shows("sidebar"));
    // The strip's item shows the place again.
    ui.click(name("pull-requests-item"));
    assert!(ui.shows_pull_requests());
    assert!(ui.shows("inbox"));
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
    let view = ui.pr_view().unwrap();

    // Another workspace: the window shows it, Pull requests stays.
    let workspaces = ui.cx.read(|cx| shell.read(cx).workspaces().clone());
    let to = other.id.clone();
    ui.cx
        .update(|cx| workspaces.update(cx, |w, cx| w.switch_to(to, cx)));
    ui.wait_for("the other workspace", |ui| {
        ui.workspace().is_some_and(|w| w.id == other.id)
    });
    assert!(!ui.shows_pull_requests());
    assert!(ui.shows(name("pull-requests-item")));
    ui.assert_workspace_clean();

    // Back to Pull requests: the same PR view, not a new one.
    ui.click(name("pull-requests-item"));
    assert!(ui.shows_pull_requests());
    assert_eq!(ui.pr_view(), Some(view.clone()));

    // And back to the first workspace (the rail's switch, as the strip's).
    let to = first.id.clone();
    ui.cx
        .update(|cx| workspaces.update(cx, |w, cx| w.switch_to(to, cx)));
    ui.wait_for("the first workspace", |ui| {
        ui.workspace().is_some_and(|w| w.id == first.id)
    });
    assert!(!ui.shows_pull_requests());
    ui.assert_workspace_clean();
    ui.click(name("pull-requests-item"));
    assert_eq!(ui.pr_view(), Some(view));
}

#[test]
fn the_place_comes_back_after_a_restart_as_it_stood() {
    let rows = board();
    let fixture = Fixture::new(snapshot(
        vec![account("github.com", AccountState::Ok)],
        &rows,
    ));
    let store = MemoryLayoutStore::default();
    let id = id_of(&rows, 470);
    let saved_place =
        |store: &MemoryLayoutStore| store.load(PULL_REQUESTS_KEY).unwrap().expect("saved").place;
    {
        let mut ui = open_ui_with(&fixture, store.clone());
        ui.show_inbox();
        let shell = ui.shell.clone();
        let open = id.clone();
        ui.frame(|window, cx| shell.update(cx, |s, cx| s.open_change_request(open, window, cx)));
        ui.wait_for("the PR view", |ui| ui.pr_view().is_some());
        ui.cx.update(|cx| shell.update(cx, |s, cx| s.save_now(cx)));
    }
    // Saved as the user's, not under a workspace, with where it stood.
    let saved = store.load(PULL_REQUESTS_KEY).unwrap().expect("saved");
    assert_eq!(saved_kinds(&saved), vec!["inbox", "pull-request"]);
    assert_eq!(saved.place, Some(PlaceState::Shown));

    // Shown at quit: shown again, with its tabs, and the workspace that
    // opens behind it doesn't take the window.
    {
        let mut ui = open_ui_with(&fixture, store.clone());
        assert!(ui.shows_pull_requests());
        assert!(ui.shows(name("pull-requests-item")));
        assert!(!ui.shows("sidebar"));
        ui.assert_workspace_clean();
        let view = ui.pr_view().expect("the PR view");
        assert_eq!(ui.cx.read(|cx| view.read(cx).id().clone()), id);
        assert!(ui.tab().is_some());
        assert!(ui.place_has_focus());
        // Behind the workspace: saved so at once.
        let shell = ui.shell.clone();
        ui.cx
            .update(|cx| shell.update(cx, |s, cx| s.show_workspace(cx)));
        assert_eq!(saved_place(&store), Some(PlaceState::Open));
    }

    // On the strip at quit: on the strip again, the workspace shown.
    {
        let mut ui = open_ui_with(&fixture, store.clone());
        assert_eq!(ui.place(), PullRequests::Open);
        assert!(ui.shows(name("pull-requests-item")));
        assert!(ui.shows("sidebar"));
        ui.click(name("pull-requests-close"));
        assert_eq!(saved_place(&store), None);
    }

    // Closed at quit: not on the strip; the first click brings it back
    // with its tabs.
    let mut ui = open_ui_with(&fixture, store);
    assert_eq!(ui.place(), PullRequests::Closed);
    assert!(!ui.shows(name("pull-requests-item")));
    ui.click(name("rail-inbox"));
    ui.wait_for("the PR view", |ui| ui.pr_view().is_some());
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
    assert!(ui.shows_pull_requests());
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
    assert!(ui.shows_pull_requests());
    assert_eq!(ui.place(), PullRequests::Shown);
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
    assert_eq!(ui.place(), PullRequests::Open);
    assert!(ui.shows(name("pull-requests-item")));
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
    // the inbox and two PR views among its tabs. One of those is open in
    // the place already.
    let workspace = fixture.daemon.open(&fixture.project);
    let (a, b) = (id_of(&rows, 482), id_of(&rows, 1290));
    let store = MemoryLayoutStore::default();
    store
        .save(
            &workspace.id.0,
            &layout_of(&[
                ("inbox", coqo_ui::serde_json::Value::Null),
                ("pull-request", json!({ "id": a })),
                ("agents", coqo_ui::serde_json::Value::Null),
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
    ui.wait_for("the place", |ui| ui.place_dock().is_some());
    // The workspace keeps its own tab; the others moved, none doubled, and
    // the place is on the strip without taking the window.
    assert_eq!(ui.workspace_kinds(), vec!["agents"]);
    let mut kinds = ui.place_kinds();
    kinds.sort();
    assert_eq!(kinds, vec!["inbox", "pull-request", "pull-request"]);
    assert_eq!(ui.place(), PullRequests::Open);
    assert!(ui.shows(name("pull-requests-item")));
    // Saved so: the workspace's layout without them, the place's with.
    let shell = ui.shell.clone();
    ui.cx.update(|cx| shell.update(cx, |s, cx| s.save_now(cx)));
    let saved = store.load(&workspace.id.0).unwrap().unwrap();
    assert!(
        saved_kinds(&saved)
            .iter()
            .all(|k| k != "inbox" && k != "pull-request")
    );
    let place = store.load(PULL_REQUESTS_KEY).unwrap().unwrap();
    assert_eq!(saved_kinds(&place).len(), 3);
}

/// Renders the Pull requests place offscreen, for comparison with the
/// board (Strip-PR, its strip styled as Strip-B2): shown with the inbox and
/// two PR views at 1440 × 900 and 900 × 600, and on the strip while a
/// worktree is shown. Needs a GPU:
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
        ("on-strip", (1440., 900.), false),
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
