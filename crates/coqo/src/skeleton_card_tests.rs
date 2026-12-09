// SPDX-License-Identifier: Apache-2.0

//! The skeleton's chat card and the agents overview's waiting state
//! (#420), against a real `coqod` served in-process: the fake agent
//! proposes through `skeletons/create` (what the bridge's
//! `propose_skeleton` sends), and the user reviews through the same
//! methods the review tab uses.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_agents::{model::CreateSessionParams, testing::ScriptedProvider};
use coqo_protocol::methods::{
    agents::{self as agm, SessionId},
    skeletons::{self as skm, CreateSkeletonParams, SkeletonId, SkeletonState},
    workspace::WorkspaceId,
};
use coqo_ui::serde_json::{Value, json};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use crate::{
    agents::{self, view::AgentsTab},
    chat::{self, tab::ChatTab},
    daemon::{self, DaemonConfig},
    shell::{DEFAULT_WORKSPACE, Shell},
    skeleton::review,
    test_support::{AgentDaemon, TIMEOUT, write},
    workspace::{self, Workspaces},
};

const MAIN: &str = "fn main() {}\n";
const MAIN_STUB: &str = "fn main() {\n    run(1);\n}\n\nfn run(_amount: u64) {}\n";
const POLICY: &str = "pub struct RefundPolicy;\n";

/// A skeleton of two files and one decision.
fn draft(title: &str) -> Value {
    json!({
        "title": title,
        "summary": "Refunds may be partial.",
        "elements": [{
            "id": "main",
            "role": "The entry point runs a refund",
            "path": "src/main.rs", "change": "modify",
            "edits": [{ "old_text": MAIN, "new_text": MAIN_STUB }],
        }, {
            "id": "policy",
            "role": "What is left to refund",
            "path": "src/policy.rs", "change": "add", "content": POLICY,
        }],
        "decisions": [{
            "id": "d1",
            "question": "Do pending refunds count?",
            "options": ["Pending and settled", "Settled only"],
            "element_refs": ["policy"],
        }],
    })
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    daemon: AgentDaemon,
    project: PathBuf,
    _tmp: tempfile::TempDir,
}

fn open_ui() -> Ui {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("shop");
    write(&project, "src/main.rs", MAIN);
    let project = project.canonicalize().unwrap();
    let daemon = AgentDaemon::start(tmp.path(), &ScriptedProvider::new());
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let config_paths = daemon.paths.clone();
    let folder = project.clone();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(config_paths);
        config.spawn = false;
        daemon::init(config, cx);
        workspace::init(Some(folder), cx);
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
        cx,
        window,
        shell,
        daemon,
        project,
        _tmp: tmp,
    };
    ui.wait_for("the workspace", |ui| ui.workspace().is_some());
    ui.cx
        .update_window(ui.window, |_, window, _| window.activate_window())
        .unwrap();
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

    fn workspace(&mut self) -> Option<WorkspaceId> {
        self.cx
            .read(|cx| Some(Workspaces::global(cx)?.read(cx).current()?.id.clone()))
    }

    fn click(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
    }

    fn exists(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn session(&mut self) -> SessionId {
        let ws = self.workspace().unwrap();
        let cwd = Path::new(&self.project).to_string_lossy().into_owned();
        self.daemon.with_client(async move |client| {
            client
                .request::<agm::Create>(CreateSessionParams {
                    provider: "fake".into(),
                    cwd,
                    workspace: Some(ws.0),
                    title: Some("Partial refunds".into()),
                    mode: None,
                    from: None,
                    parent: None,
                })
                .await
                .unwrap()
                .id
        })
    }

    /// The agent proposes the session's next skeleton revision.
    fn propose(&mut self, session: &SessionId, title: &str) -> SkeletonId {
        let params = CreateSkeletonParams {
            workspace: self.workspace().unwrap(),
            session: session.0.clone(),
            skeleton: draft(title),
        };
        self.daemon.with_client(async move |client| {
            client.request::<skm::Create>(params).await.unwrap().id
        })
    }

    /// The user has seen every element and answered the decision.
    fn review_it(&mut self, id: &SkeletonId, revision: u32) {
        let (id, id2) = (id.clone(), id.clone());
        self.daemon.with_client(async move |client| {
            client
                .request::<skm::MarkSeen>(skm::MarkSeenParams {
                    id,
                    revision,
                    elements: vec!["main".into(), "policy".into()],
                })
                .await
                .unwrap();
            client
                .request::<skm::Answer>(skm::AnswerDecisionParams {
                    id: id2,
                    revision,
                    decision: "d1".into(),
                    option: Some("Settled only".into()),
                    text: None,
                })
                .await
                .unwrap();
        });
    }

    fn approve(&mut self, id: &SkeletonId, revision: u32) {
        let id = id.clone();
        self.daemon.with_client(async move |client| {
            client
                .request::<skm::Approve>(skm::ApproveSkeletonParams {
                    id,
                    revision,
                    mode: None,
                    note: None,
                })
                .await
                .unwrap()
        });
    }

    fn send_back(&mut self, id: &SkeletonId, revision: u32) {
        let id = id.clone();
        self.daemon.with_client(async move |client| {
            client
                .request::<skm::SendBack>(skm::SendBackSkeletonParams {
                    id,
                    revision,
                    note: Some("Smaller, please".into()),
                    comments: Vec::new(),
                })
                .await
                .unwrap()
        });
    }

    /// Open the session's chat tab.
    fn chat(&mut self, session: &SessionId) -> Entity<ChatTab> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        let session = session.clone();
        let s = session.clone();
        self.frame(|window, cx| chat::open_session(dock.downgrade(), s, window, cx));
        self.wait_for("the chat", |ui| ui.chat_tab(&session).is_some());
        self.chat_tab(&session).unwrap()
    }

    fn chat_tab(&mut self, session: &SessionId) -> Option<Entity<ChatTab>> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            let tab = dock.find_tab(chat::KIND, &session.0, cx)?;
            dock.tab(tab)?.downcast::<ChatTab>()
        })
    }

    /// The chat's skeleton cards: entry, headline, second line.
    fn cards(&mut self, chat: &Entity<ChatTab>) -> Vec<(usize, String, String)> {
        self.cx.read(|cx| chat.read(cx).skeleton_cards(cx))
    }

    fn wait_for_card(&mut self, chat: &Entity<ChatTab>, card: usize, detail: &str) {
        let what = format!("card {card} to say {detail:?}");
        self.wait_for(&what, |ui| {
            ui.cards(chat).get(card).is_some_and(|c| c.2 == detail)
        });
    }

    fn review_open(&mut self, id: &SkeletonId) -> bool {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            dock.read(cx)
                .find_tab(review::KIND, &review::key(id), cx)
                .is_some()
        })
    }

    fn state(&self, id: &SkeletonId) -> SkeletonState {
        let id = id.clone();
        self.daemon.with_client(async move |client| {
            client
                .request::<skm::Get>(skm::SkeletonParams { id, revision: None })
                .await
                .unwrap()
                .state
        })
    }
}

#[test]
fn the_card_shows_the_proposal_with_its_counts_and_review_opens_the_tab() {
    // About the panel's cards: the panel is shown, as for a user who
    // keeps it open.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    let mut ui = open_ui();
    let session = ui.session();
    let id = ui.propose(&session, "Partial refunds");
    let chat = ui.chat(&session);

    ui.wait_for("the card", |ui| !ui.cards(&chat).is_empty());
    let cards = ui.cards(&chat);
    assert_eq!(cards.len(), 1);
    let (entry, headline, detail) = cards[0].clone();
    assert_eq!(headline, "Skeleton proposed: Partial refunds · 2 elements");
    assert_eq!(detail, "r1 · Proposed · 0 of 1 decisions · 0 of 2 seen");
    assert!(ui.exists(("chat-skeleton", entry)));
    assert!(ui.exists(("chat-skeleton-review", entry)));
    assert!(!ui.review_open(&id));

    // The session panel's Skeleton area lists it and opens the review too.
    assert!(ui.exists("chat-skeleton-area-row"));
    ui.click("chat-skeleton-area-row");
    ui.wait_for("the review tab", |ui| ui.review_open(&id));

    // The counts follow the review.
    ui.review_it(&id, 1);
    ui.wait_for_card(&chat, 0, "r1 · Proposed · 1 of 1 decisions · 2 of 2 seen");

    // Approved: the stubs are written, and the card says so.
    ui.approve(&id, 1);
    ui.wait_for_card(&chat, 0, "r1 · Approved · 2 files written");
    // Back in the chat (the review tab is in front).
    ui.chat(&session);
    ui.wait_for("no Review button", |ui| {
        !ui.exists(("chat-skeleton-review", entry))
    });
    ui.wait_for("the link to r1", |ui| {
        ui.exists(("chat-skeleton-open", entry))
    });
    assert_eq!(
        std::fs::read_to_string(ui.project.join("src/policy.rs")).unwrap(),
        POLICY
    );
}

#[test]
fn a_new_revision_gets_its_own_card_and_sending_back_updates_it() {
    let mut ui = open_ui();
    let session = ui.session();
    let first = ui.propose(&session, "Partial refunds");
    let chat = ui.chat(&session);
    ui.wait_for("the first card", |ui| ui.cards(&chat).len() == 1);

    // r2 supersedes r1: two cards, the old one no longer under review.
    let second = ui.propose(&session, "Partial refunds, smaller");
    assert_eq!(first, second, "the next revision of the same skeleton");
    ui.wait_for("two cards", |ui| ui.cards(&chat).len() == 2);
    ui.wait_for_card(&chat, 0, "r1 · Superseded");
    let cards = ui.cards(&chat);
    assert_eq!(
        cards[1].1,
        "Skeleton proposed: Partial refunds, smaller · 2 elements"
    );
    assert_eq!(cards[1].2, "r2 · Proposed · 0 of 1 decisions · 0 of 2 seen");
    ui.wait_for("only r2 can be reviewed", |ui| {
        !ui.exists(("chat-skeleton-review", cards[0].0))
            && ui.exists(("chat-skeleton-review", cards[1].0))
    });

    // Sent back: r2's card says so and offers no Review.
    ui.send_back(&second, 2);
    ui.wait_for_card(&chat, 1, "r2 · Changes requested");
    ui.wait_for("no Review button", |ui| {
        !ui.exists(("chat-skeleton-review", cards[1].0))
    });
    assert_eq!(ui.state(&second), SkeletonState::ChangesRequested);
}

#[test]
fn the_overview_says_a_session_waits_for_its_skeleton_until_it_is_approved() {
    let mut ui = open_ui();
    let session = ui.session();
    let id = ui.propose(&session, "Partial refunds");

    ui.click(ElementId::Name("rail-agents".into()));
    ui.wait_for("the overview", |ui| ui.overview().is_some());
    let tab = ui.overview().unwrap();
    let waiting = |ui: &mut Ui| {
        let tab = tab.clone();
        let session = session.clone();
        ui.cx.read(|cx| {
            let info = tab
                .read(cx)
                .rows(cx)
                .into_iter()
                .find(|r| r.id == session)?;
            tab.read(cx).waiting_skeleton(&info, cx)
        })
    };
    ui.wait_for("the waiting state", |ui| waiting(ui).is_some());
    assert_eq!(
        agents::WAITING_FOR_SKELETON,
        "Waiting for your skeleton approval"
    );
    assert!(ui.exists(("agents-skeleton-link", 0usize)));

    // The link opens the review.
    assert!(!ui.review_open(&id));
    ui.click(("agents-skeleton-link", 0usize));
    ui.wait_for("the review tab", |ui| ui.review_open(&id));

    // Approved: the waiting state goes.
    ui.review_it(&id, 1);
    ui.approve(&id, 1);
    ui.wait_for("no waiting state", |ui| {
        waiting(ui).is_none() && !ui.exists(("agents-skeleton-link", 0usize))
    });
}

impl Ui {
    fn overview(&mut self) -> Option<Entity<AgentsTab>> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter(|t| t.kind == agents::KIND)
                .find_map(|t| dock.tab(t.id)?.downcast::<AgentsTab>())
        })
    }
}
