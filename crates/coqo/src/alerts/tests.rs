// SPDX-License-Identifier: Apache-2.0

//! The bell, the alert center and the toast against a daemon served
//! in-process: the real workspace, session, buffer, question and alert
//! services, with `ScriptedProvider` as the agent. Sessions are started by
//! another client (as if the UI had been closed), so their alerts are news
//! to this window.

use std::{
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use coqo_agents::{
    AgentUpdate, PermissionAsk,
    model::{
        ContentBlock, CreateSessionParams, PermissionOption, PermissionOptionKind, PromptParams,
        SessionId, StopReason,
    },
    testing::{ScriptedProvider, Step},
};
use coqo_protocol::Client;
use coqo_protocol::methods::{
    agents as agm,
    alerts::{Alert, AlertKind, AlertTarget},
    editor::LineRange,
    questions::{self as qm, AnswerParams, CreateParams, NewAnchor, QuestionKind},
    workspace::WorkspaceInfo,
};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};
use tempfile::TempDir;
use tokio::sync::Notify;

use super::AlertCenter;
use crate::{
    chat::{self, tab::ChatTab},
    daemon::{self, DaemonConfig},
    files::editor::{self, FileEditor},
    shell::{DEFAULT_WORKSPACE, Shell},
    workspace::{self, Workspaces},
};

const TIMEOUT: Duration = Duration::from_secs(10);

use crate::test_support::AgentDaemon as TestDaemon;

struct Fixture {
    _tmp: TempDir,
    project: PathBuf,
    daemon: TestDaemon,
}

impl Fixture {
    fn new(provider: &ScriptedProvider) -> Self {
        Self::with_daemon(provider, TestDaemon::start)
    }

    /// A daemon that lists alerts but refuses every change to them.
    fn refusing_edits(provider: &ScriptedProvider) -> Self {
        Self::with_daemon(provider, TestDaemon::refusing_alert_edits)
    }

    fn with_daemon(
        provider: &ScriptedProvider,
        start: impl FnOnce(&std::path::Path, &ScriptedProvider) -> TestDaemon,
    ) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("demo-project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join("src/main.rs"),
            "fn main() {\n    let x = 1;\n}\n",
        )
        .unwrap();
        let project = project.canonicalize().unwrap();
        let daemon = start(tmp.path(), provider);
        Self {
            _tmp: tmp,
            project,
            daemon,
        }
    }

    /// Start a session in `ws` and prompt it, from another client.
    fn start_session(&self, ws: &WorkspaceInfo) -> SessionId {
        let cwd = self.project.to_string_lossy().into_owned();
        let ws = ws.id.0.clone();
        self.daemon.with_client(async move |client| {
            let id = client
                .request::<agm::Create>(CreateSessionParams {
                    provider: "fake".into(),
                    cwd,
                    workspace: Some(ws),
                    title: Some("Run the tests".into()),
                    mode: None,
                    from: None,
                    parent: None,
                })
                .await
                .unwrap()
                .id;
            prompt(&client, &id).await;
            id
        })
    }

    fn prompt(&self, id: &SessionId) {
        let id = id.clone();
        self.daemon
            .with_client(async move |client| prompt(&client, &id).await);
    }
}

async fn prompt(client: &Client, id: &SessionId) {
    client
        .request::<agm::Prompt>(PromptParams {
            session: id.clone(),
            content: vec![ContentBlock::text("go")],
        })
        .await
        .unwrap();
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

fn open_ui(fixture: &Fixture) -> Ui {
    let mut cx = TestAppContext::single();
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
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    let mut ui = Ui { cx, window, shell };
    ui.wait_for("the workspace", |ui| ui.workspace().is_some());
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

    fn workspace(&mut self) -> Option<WorkspaceInfo> {
        self.cx
            .read(|cx| Workspaces::global(cx)?.read(cx).current().cloned())
    }

    fn shows(&mut self, id: &str) -> bool {
        self.shows_id(name(id))
    }

    fn shows_id(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn click(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
    }

    /// The alert center's alert of `session`, once `ok` holds for it.
    fn alert(&mut self, session: &SessionId, ok: impl Fn(&Alert) -> bool) -> Alert {
        let found = |ui: &mut Self| {
            ui.cx.read(|cx| {
                AlertCenter::global(cx)
                    .unwrap()
                    .read(cx)
                    .alerts()
                    .into_iter()
                    .find(|a| a.session.as_ref() == Some(session) && ok(a))
                    .cloned()
            })
        };
        self.wait_for("the alert", |ui| found(ui).is_some());
        found(self).unwrap()
    }

    fn chat_sessions(&mut self) -> Vec<SessionId> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter(|t| t.kind == chat::KIND)
                .filter_map(|t| dock.tab(t.id)?.downcast::<ChatTab>())
                .map(|t| t.read(cx).session().clone())
                .collect()
        })
    }

    /// The question whose popover the file tab of `path` shows.
    fn popover_in(&mut self, path: &str) -> Option<qm::QuestionId> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter_map(|t| dock.tab(t.id)?.downcast::<FileEditor>())
                .find(|t| t.read(cx).path() == path)
                .and_then(|t| t.read(cx).popover_question(cx))
        })
    }

    fn file_tabs(&mut self) -> Vec<String> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter(|t| t.kind == editor::KIND)
                .filter_map(|t| dock.tab(t.id)?.downcast::<FileEditor>())
                .map(|t| t.read(cx).path().to_owned())
                .collect()
        })
    }
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

fn ask() -> PermissionAsk {
    PermissionAsk {
        title: "Run cargo test".into(),
        tool_call: None,
        options: vec![PermissionOption {
            id: "allow-once".into(),
            name: "Allow once".into(),
            kind: PermissionOptionKind::AllowOnce,
        }],
        questions: Vec::new(),
    }
}

#[test]
fn a_permission_request_rings_the_bell_and_opening_it_leads_to_the_chat() {
    let provider = ScriptedProvider::new().turn([
        Step::Permission(ask()),
        Step::Update(AgentUpdate::AgentMessageChunk(ContentBlock::text(
            "Tests pass",
        ))),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(&provider);
    let mut ui = open_ui(&fixture);
    let ws = ui.workspace().unwrap();
    assert!(!ui.shows("alerts-badge-needs-you"));
    let id = fixture.start_session(&ws);

    // The bell counts it in sand, and a toast shows it.
    let alert = ui.alert(&id, |a| a.is_unread() && a.kind == AlertKind::NeedsYou);
    assert_eq!(alert.title, "Permission requested: Run cargo test");
    ui.wait_for("the sand badge", |ui| ui.shows("alerts-badge-needs-you"));
    // The badge sits in the bell's top-right corner and leaves the icon
    // (the middle 18 px of the 30 px button) mostly visible.
    let (button, badge) = ui.frame(|window, _| {
        (
            window.find(name("alerts")).bounds(),
            window.find(name("alerts-badge-needs-you")).bounds(),
        )
    });
    crate::test_support::assert_badge_off_icon(button, 18., badge, 0.1);
    ui.wait_for("the toast", |ui| ui.shows("alerts-toast"));
    let toast = ui.cx.read(|cx| ui.shell.read(cx).toast().cloned());
    assert_eq!(toast.map(|t| t.id), Some(alert.id));

    // The bell opens the alert center; the alert opens the chat.
    ui.click(name("alerts"));
    ui.wait_for("the alert center", |ui| ui.shows("alerts-center"));
    // Two short lines per alert: the title, then which chat it is about
    // (#1212); the whole text is in its tooltip.
    let height = ui.frame(|window, _| window.find(super::view::row_id(0)).bounds().size.height);
    assert!(
        height <= coqo_ui::gpui::px(48.),
        "the row is {height:?} high"
    );
    assert!(
        ui.shows_id(("alert-subject", 0usize)),
        "the chat it is about"
    );
    ui.click(super::view::row_id(0));
    ui.wait_for("the chat tab", |ui| ui.chat_sessions() == [id.clone()]);
    assert!(!ui.shows("alerts-center"), "it closes");
    assert!(!ui.shows("alerts-toast"), "the toast goes too");
    ui.wait_for("the badge to go", |ui| !ui.shows("alerts-badge-needs-you"));
    let read = ui.alert(&id, |a| a.id == alert.id);
    assert!(read.read && read.is_active(), "read, still standing");

    // Answering the request in the chat resolves it.
    let allow = |ui: &mut Ui| {
        ui.frame(|window, _| {
            (0..16)
                .map(|ix| format!("chat-permission-{ix}-allow-once"))
                .find(|button| window.try_find(name(button)).is_some())
        })
    };
    ui.wait_for("the permission card", |ui| allow(ui).is_some());
    let button = allow(&mut ui).unwrap();
    ui.click(name(&button));
    let resolved = ui.alert(&id, |a| {
        a.source == "agents.permission" && a.resolved_at.is_some()
    });
    assert_eq!(resolved.id, alert.id);
    // The chat is on screen, so the turn's end is read at once.
    let done = ui.alert(&id, |a| a.kind == AlertKind::Done);
    ui.wait_for("done read", |ui| ui.alert(&id, |a| a.id == done.id).read);
}

#[test]
fn a_waiting_question_opens_its_code_and_an_error_turns_the_bell_rose() {
    let release = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([
            Step::Wait(Arc::clone(&release)),
            Step::Stop(StopReason::EndTurn),
        ])
        .turn([Step::Fail("npm ERR! ERESOLVE".into())]);
    let fixture = Fixture::new(&provider);
    let mut ui = open_ui(&fixture);
    let ws = ui.workspace().unwrap();
    let id = fixture.start_session(&ws);

    // The agent asks about line 2 of src/main.rs.
    let (wsid, root, session) = (ws.id.clone(), ws.roots[0].id, id.0.clone());
    let question = fixture.daemon.with_client(async move |client| {
        client
            .request::<qm::Create>(CreateParams {
                origin: None,
                workspace: wsid,
                session,
                kind: QuestionKind::Clarification,
                body: "Why **1**?".into(),
                options: vec![],
                severity: None,
                anchors: vec![NewAnchor {
                    root,
                    path: "src/main.rs".into(),
                    lines: LineRange { start: 1, end: 1 },
                }],
            })
            .await
            .unwrap()
    });
    let alert = ui.alert(&id, |a| a.is_unread() && a.source == "agents.question");
    assert_eq!(alert.body.as_deref(), Some("Why 1?"));
    assert!(matches!(
        alert.target,
        Some(AlertTarget::Question { question: q, .. }) if q == question.id
    ));
    ui.wait_for("the sand badge", |ui| ui.shows("alerts-badge-needs-you"));

    // Opening it opens the code it is pinned to, with the question's
    // popover.
    ui.click(name("alerts"));
    ui.wait_for("the alert center", |ui| ui.shows("alerts-center"));
    ui.click(super::view::row_id(0));
    ui.wait_for("the file tab", |ui| ui.file_tabs() == ["src/main.rs"]);
    ui.wait_for("the question's popover", |ui| {
        ui.popover_in("src/main.rs") == Some(question.id)
    });

    // Answering resolves it; the finished turn is done (sage).
    let qid = question.id;
    fixture.daemon.with_client(async move |client| {
        client
            .request::<qm::Answer>(AnswerParams {
                id: qid,
                option: None,
                text: Some("Because".into()),
            })
            .await
            .unwrap();
    });
    ui.alert(&id, |a| {
        a.source == "agents.question" && a.resolved_at.is_some()
    });
    release.notify_one();
    ui.alert(&id, |a| a.kind == AlertKind::Done && a.is_unread());
    ui.wait_for("the done badge", |ui| ui.shows("alerts-badge-done"));

    // The next turn fails: rose.
    fixture.prompt(&id);
    let failed = ui.alert(&id, |a| a.kind == AlertKind::Error && a.is_unread());
    assert_eq!(failed.body.as_deref(), Some("npm ERR! ERESOLVE"));
    ui.wait_for("the rose badge", |ui| ui.shows("alerts-badge-error"));
    // No toast for an error: only what needs you pops up.
    assert!(!ui.shows("alerts-toast"));

    // Dismissing it empties the center.
    ui.click(name("alerts"));
    ui.wait_for("the alert center", |ui| ui.shows("alerts-center"));
    ui.click(name("alerts-dismiss-all"));
    ui.wait_for("an empty center", |ui| ui.shows("alerts-empty"));
    assert!(!ui.shows("alerts-badge-error"));
}

/// Renders the alert center and a toast offscreen to PNGs, for visual
/// review against board 6. Needs a GPU:
/// `cargo test -p coqo -- --ignored alert_screenshots`. Writes to
/// `$COQO_SHOT_DIR` (default: the system temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn alert_screenshots() {
    use coqo_protocol::methods::alerts::AlertId;
    use coqo_protocol::methods::workspace::{RootId, WorkspaceId, WorkspaceRoot};
    use coqo_ui::test::render_offscreen;

    use crate::workspace::KnownWorkspaces;

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let ws = |ix: i64, name: &str| WorkspaceInfo {
        id: WorkspaceId(format!("ws-{ix}")),
        name: name.into(),
        roots: vec![WorkspaceRoot {
            id: RootId(0),
            path: format!("/home/you/code/{name}"),
            name: name.into(),
        }],
        created_at: ix,
        last_opened_at: ix,
        open: true,
        project: None,
        rail_position: None,
        home: false,
        color: None,
        icon: None,
    };
    let now = super::now_ms();
    let alert = |id: u64, ws: i64, kind, title: &str, body: &str, mins: i64, read: bool| Alert {
        id: AlertId(id),
        workspace: Some(WorkspaceId(format!("ws-{ws}"))),
        session: Some(SessionId(format!("s-{id}"))),
        source: "agents.question".into(),
        key: format!("s-{id}"),
        kind,
        title: title.into(),
        body: (!body.is_empty()).then(|| body.into()),
        target: None,
        created_at: now - mins * 60_000,
        updated_at: now,
        read,
        dismissed: false,
        resolved_at: None,
        seq: id,
    };
    let alerts = vec![
        alert(
            1,
            1,
            AlertKind::NeedsYou,
            "Claude Code asked a question",
            "Loyalty bonus before or after the 500 EUR cap?",
            18,
            false,
        ),
        alert(
            2,
            1,
            AlertKind::NeedsYou,
            "Permission requested: docker compose up -d postgres",
            "Fix flaky OrderControllerIT",
            4,
            false,
        ),
        alert(
            3,
            2,
            AlertKind::Error,
            "Gemini CLI failed",
            "npm ERR! ERESOLVE peer react@19 conflict",
            41,
            false,
        ),
        alert(
            4,
            3,
            AlertKind::Done,
            "Claude Code finished",
            "Retry policy for 3DS callbacks",
            60,
            true,
        ),
        {
            let mut a = alert(
                5,
                1,
                AlertKind::NeedsYou,
                "3 pull requests wait for your review",
                "",
                7,
                false,
            );
            a.source = "mod.me.reviews".into();
            a
        },
        // A proposal's alert is a core source's, but carries the mod's
        // marker and name (#1023).
        {
            let mut a = alert(
                6,
                1,
                AlertKind::NeedsYou,
                "Tickets proposes a change to 2 files",
                "Link T-412 in the retry policy",
                1,
                false,
            );
            a.source = "mods.proposal".into();
            a.target = Some(AlertTarget::ModProposal {
                mod_id: "acme.tickets".into(),
                proposal: coqo_protocol::methods::mods::ProposalId("p-1".into()),
            });
            a
        },
    ];
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
            workspace::init(None, cx);
            crate::shell::init(cx);
            let list = vec![
                ws(1, "checkout-service"),
                ws(2, "web-storefront"),
                ws(3, "payments-gateway"),
            ];
            let known = KnownWorkspaces::global(cx).unwrap();
            known.update(cx, |k, cx| k.set_for_tests(list.clone(), cx));
            let center = AlertCenter::global(cx).unwrap();
            center.update(cx, |c, cx| {
                c.sources
                    .insert("mod.me.reviews".into(), "Review queue".into());
                c.sources
                    .insert("mod.acme.tickets".into(), "Tickets".into());
                c.set_for_tests(alerts.clone(), cx)
            });
            let store = Rc::new(MemoryLayoutStore::default());
            let toast = alerts[5].clone();
            cx.new(|cx| {
                let mut shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                shell
                    .workspaces()
                    .update(cx, |w, cx| w.set_current_for_tests(list[0].clone(), cx));
                shell.rail().update(cx, |rail, cx| rail.toggle_alerts(cx));
                shell.show_toast_for_tests(toast);
                shell
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-alerts-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

type Sent = Vec<(super::notify::Notice, Box<dyn FnOnce() + Send>)>;

/// Records the notifications instead of showing them.
#[derive(Default)]
struct FakeNotifier {
    sent: std::sync::Mutex<Sent>,
    /// Notifications shown and not yet closed (their handle not dropped).
    open: Arc<std::sync::atomic::AtomicUsize>,
}

struct OpenGuard(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for OpenGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl FakeNotifier {
    fn open(&self) -> usize {
        self.open.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl super::notify::Notifier for FakeNotifier {
    fn notify(
        &self,
        notice: super::notify::Notice,
        on_click: Box<dyn FnOnce() + Send>,
    ) -> super::notify::Shown {
        self.sent.lock().unwrap().push((notice, on_click));
        self.open.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::new(OpenGuard(self.open.clone()))
    }
}

fn alert_of(kind: AlertKind, body: Option<&str>) -> Alert {
    Alert {
        id: coqo_protocol::methods::alerts::AlertId(1),
        workspace: None,
        session: None,
        source: "agents.permission".into(),
        key: "s".into(),
        kind,
        title: "Permission requested: Run cargo test".into(),
        body: body.map(str::to_owned),
        target: None,
        created_at: 1,
        updated_at: 1,
        read: false,
        dismissed: false,
        resolved_at: None,
        seq: 1,
    }
}

#[test]
fn a_notification_is_for_a_background_window_and_an_alert_that_is_not_just_info() {
    use super::notify::should_notify;
    let needs = alert_of(AlertKind::NeedsYou, None);
    assert!(should_notify(&needs, false, true, false));
    assert!(
        !should_notify(&needs, true, true, false),
        "focused: the toast"
    );
    assert!(!should_notify(&needs, false, false, false), "setting off");
    assert!(!should_notify(&needs, false, true, true), "do not disturb");
    assert!(!should_notify(
        &alert_of(AlertKind::Info, None),
        false,
        true,
        false
    ));
    assert!(should_notify(
        &alert_of(AlertKind::Error, None),
        false,
        true,
        false
    ));
}

#[test]
fn a_notification_carries_only_the_title_and_a_short_first_line() {
    use super::notify::Notice;
    let long = format!(
        "a summary {}\nsecond line: contents of a file",
        "x".repeat(300)
    );
    let notice = Notice::of(&alert_of(AlertKind::NeedsYou, Some(&long)));
    assert_eq!(notice.title, "Permission requested: Run cargo test");
    let summary = notice.summary.unwrap();
    assert!(summary.chars().count() <= 161 && summary.ends_with('…'));
    assert!(!summary.contains("second line"));
    assert_eq!(Notice::of(&alert_of(AlertKind::Done, None)).summary, None);
}

#[test]
fn an_alert_raises_a_notification_while_the_window_is_in_the_background() {
    let provider =
        ScriptedProvider::new().turn([Step::Permission(ask()), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(&provider);
    let mut ui = open_ui(&fixture);
    let ws = ui.workspace().unwrap();
    let fake = Arc::new(FakeNotifier::default());
    ui.cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, _| c.set_notifier_for_tests(fake.clone()));
    });
    coqo_ui::gpui::VisualTestContext::from_window(ui.window, &ui.cx).deactivate_window();
    ui.cx.run_until_parked();
    assert!(
        !ui.frame(|window, _| window.is_window_active()),
        "the window is in the background"
    );

    let id = fixture.start_session(&ws);
    ui.alert(&id, |a| a.is_unread() && a.kind == AlertKind::NeedsYou);
    let sent = fake.sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "one OS notification for the new alert");
    assert!(sent[0].0.title.starts_with("Permission requested"));
}

#[test]
fn clicking_a_notification_opens_the_alerts_chat() {
    let provider =
        ScriptedProvider::new().turn([Step::Permission(ask()), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(&provider);
    let mut ui = open_ui(&fixture);
    let ws = ui.workspace().unwrap();
    let fake = Arc::new(FakeNotifier::default());
    ui.cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, _| c.set_notifier_for_tests(fake.clone()));
    });
    let id = fixture.start_session(&ws);
    let alert = ui.alert(&id, |a| a.is_unread() && a.kind == AlertKind::NeedsYou);
    ui.wait_for("the toast", |ui| ui.shows("alerts-toast"));
    assert!(
        fake.sent.lock().unwrap().is_empty(),
        "the window is focused: no OS notification"
    );

    // With the window in the background, the alert is notified.
    ui.cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, cx| c.notify(&alert, false, cx));
    });
    let (notice, click) = fake.sent.lock().unwrap().pop().expect("a notification");
    assert_eq!(notice.title, alert.title);

    // Setting it off silences it.
    ui.cx.update(|cx| {
        crate::settings::set_local(cx, crate::settings::ALERTS_SYSTEM_NOTIFICATIONS, false);
        AlertCenter::global(cx)
            .unwrap()
            .update(cx, |c, cx| c.notify(&alert, false, cx));
    });
    assert!(fake.sent.lock().unwrap().is_empty());

    // Clicking it opens the chat.
    assert!(ui.chat_sessions().is_empty());
    click();
    ui.wait_for("the chat tab", |ui| ui.chat_sessions() == [id.clone()]);
}

#[test]
fn each_kind_of_alert_has_its_own_notification_setting() {
    use super::notify::kind_setting;
    use crate::settings as s;
    assert_eq!(kind_setting("agents.permission"), s::NOTIFY_PERMISSION);
    assert_eq!(kind_setting("agents.question"), s::NOTIFY_QUESTION);
    assert_eq!(kind_setting("agents.skeleton"), s::NOTIFY_SKELETON);
    assert_eq!(kind_setting("agents.error"), s::NOTIFY_BLOCKED);
    assert_eq!(kind_setting("agents.done"), s::NOTIFY_DONE);
    assert_eq!(kind_setting("mod.me.alerter"), s::NOTIFY_OTHER);

    let mut cx = TestAppContext::single();
    let center = cx.new(AlertCenter::new);
    let fake = Arc::new(FakeNotifier::default());
    center.update(&mut cx, |c, _| c.set_notifier_for_tests(fake.clone()));
    let permission = alert_of(AlertKind::NeedsYou, None);
    let done = Alert {
        source: "agents.done".into(),
        ..alert_of(AlertKind::Done, None)
    };
    // Finished turns off: only the permission request is notified.
    cx.update(|cx| s::set_local(cx, s::NOTIFY_DONE, false));
    center.update(&mut cx, |c, cx| {
        c.notify(&done, false, cx);
        c.notify(&permission, false, cx);
    });
    let sent = fake.sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "only the kind left on is notified");
    assert_eq!(sent[0].0.title, permission.title);
}

#[test]
fn macos_says_where_to_allow_notifications() {
    use super::notify::platform_note;
    assert_eq!(platform_note(false, false), None);
    assert!(
        platform_note(true, true)
            .unwrap()
            .contains("System Settings")
    );
    assert!(platform_note(true, false).unwrap().contains("Coqo.app"));
}

#[test]
fn alert_edits_while_disconnected_are_not_applied_locally() {
    use coqo_protocol::methods::alerts::AlertId;
    let mut cx = TestAppContext::single();
    let center = cx.new(AlertCenter::new);
    center.update(&mut cx, |c, cx| {
        c.set_for_tests(vec![alert_of(AlertKind::NeedsYou, None)], cx);
        c.dismiss_all(cx);
        assert_eq!(c.alerts().len(), 1, "no daemon: nothing is dismissed");
        c.dismiss(AlertId(1), cx);
        assert_eq!(c.alerts().len(), 1);
        c.mark_read(vec![AlertId(1)], cx);
        assert!(c.alerts()[0].is_unread(), "still unread");
        c.set_do_not_disturb(true, cx);
        assert!(
            c.do_not_disturb() && c.dnd_unsent,
            "kept to send on connect"
        );
    });
}

#[test]
fn a_notification_is_closed_when_its_alert_is_read_or_dismissed() {
    let provider =
        ScriptedProvider::new().turn([Step::Permission(ask()), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(&provider);
    let mut ui = open_ui(&fixture);
    let ws = ui.workspace().unwrap();
    let fake = Arc::new(FakeNotifier::default());
    ui.cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, _| c.set_notifier_for_tests(fake.clone()));
    });
    let id = fixture.start_session(&ws);
    let alert = ui.alert(&id, |a| a.is_unread() && a.kind == AlertKind::NeedsYou);

    // One handle per alert: notifying twice keeps one open.
    ui.cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, cx| c.notify(&alert, false, cx));
        center.update(cx, |c, cx| c.notify(&alert, false, cx));
    });
    assert_eq!(fake.open(), 1, "one open notification for the alert");

    ui.cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, cx| c.mark_read(vec![alert.id], cx));
    });
    assert_eq!(fake.open(), 0, "reading the alert closes its notification");

    ui.cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, cx| {
            c.alerts.get_mut(&alert.id).unwrap().read = false;
            c.notify(&alert, false, cx);
        });
    });
    assert_eq!(fake.open(), 1);
    ui.cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, cx| c.dismiss(alert.id, cx));
    });
    assert_eq!(fake.open(), 0, "dismissing closes it");
}

#[test]
fn a_change_the_daemon_refuses_is_taken_back() {
    let provider =
        ScriptedProvider::new().turn([Step::Permission(ask()), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::refusing_edits(&provider);
    let mut ui = open_ui(&fixture);
    let ws = ui.workspace().unwrap();
    let id = fixture.start_session(&ws);
    let alert = ui.alert(&id, |a| a.is_unread() && a.kind == AlertKind::NeedsYou);
    let unread = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            AlertCenter::global(cx)
                .unwrap()
                .read(cx)
                .get(alert.id)
                .map(Alert::is_unread)
        })
    };

    // Marking it read shows at once, then the refusal puts it back.
    ui.cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, cx| c.mark_read(vec![alert.id], cx));
        assert_eq!(
            center.read(cx).get(alert.id).map(Alert::is_unread),
            Some(false),
            "the change shows before the daemon answers"
        );
    });
    ui.wait_for("the refused read to be taken back", |ui| {
        unread(ui) == Some(true)
    });

    // The same for dismissing: the alert comes back.
    ui.cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, cx| c.dismiss(alert.id, cx));
        assert!(center.read(cx).get(alert.id).is_none());
    });
    ui.wait_for("the refused dismissal to be taken back", |ui| {
        unread(ui) == Some(true)
    });
}

#[test]
fn a_mod_alert_says_which_mod_raised_it() {
    use super::notify::Notice;
    let mut cx = TestAppContext::single();
    let center = cx.new(AlertCenter::new);
    let mut mine = alert_of(AlertKind::NeedsYou, None);
    mine.source = "mod.me.notes".into();
    let core = alert_of(AlertKind::NeedsYou, None);
    center.update(&mut cx, |c, cx| {
        c.sources.insert("mod.me.notes".into(), "Notes".into());
        assert_eq!(c.mod_name(&mine, cx).as_deref(), Some("Notes"));
        assert_eq!(c.mod_name(&core, cx), None, "core sources are unchanged");
        // Not listed (any more): the id, never nothing.
        mine.source = "mod.gone".into();
        assert_eq!(c.mod_name(&mine, cx).as_deref(), Some("gone"));
    });
    let notice = Notice::from_source(&mine, Some("Notes"));
    assert_eq!(
        notice.title,
        "Mod · Notes: Permission requested: Run cargo test"
    );
    assert_eq!(Notice::from_source(&core, None), Notice::of(&core));
}

/// #1023: a proposal's alert is raised under the core source "Proposed
/// changes", but it is the mod's: it carries the mod marker and name like
/// the alerts a mod raises itself, also when the mod has no alert source.
#[test]
fn a_proposal_alert_carries_the_proposing_mods_marker() {
    use super::notify::Notice;
    let mut cx = TestAppContext::single();
    let center = cx.new(AlertCenter::new);
    let mut proposal = alert_of(AlertKind::NeedsYou, None);
    proposal.source = "mods.proposal".into();
    proposal.title = "Notes proposes a change to 2 files".into();
    proposal.target = Some(AlertTarget::ModProposal {
        mod_id: "me.notes".into(),
        proposal: coqo_protocol::methods::mods::ProposalId("p1".into()),
    });
    // The same source without a mod's proposal is Coqo's own.
    let mut bare = proposal.clone();
    bare.target = None;
    cx.update(|cx| {
        center.update(cx, |c, cx| {
            assert_eq!(c.mod_name(&proposal, cx).as_deref(), Some("me.notes"));
            c.sources.insert("mod.me.notes".into(), "Notes".into());
            assert_eq!(c.mod_name(&proposal, cx).as_deref(), Some("Notes"));
            assert_eq!(c.mod_name(&bare, cx), None);
        });
    });
    let notice = Notice::from_source(&proposal, Some("Notes"));
    assert_eq!(
        notice.title,
        "Mod · Notes: Notes proposes a change to 2 files"
    );
}

#[test]
fn a_mod_alert_carries_the_mod_marker_in_the_center_and_the_toast() {
    let mut cx = TestAppContext::single();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        workspace::init(None, cx);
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
    let mut core = alert_of(AlertKind::NeedsYou, None);
    core.id = coqo_protocol::methods::alerts::AlertId(2);
    core.updated_at = 2;
    // A mod can name itself "Coqo"; the marker is what tells it apart.
    let mut mine = alert_of(AlertKind::NeedsYou, None);
    mine.source = "mod.me.fake".into();
    let (core_a, mine_a) = (core.clone(), mine.clone());
    cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, cx| {
            c.sources.insert("mod.me.fake".into(), "Coqo".into());
            c.set_for_tests(vec![core_a, mine_a], cx);
        });
        shell.update(cx, |s, cx| {
            s.rail().update(cx, |rail, cx| rail.toggle_alerts(cx));
        });
    });
    let shows = |cx: &mut TestAppContext, id: ElementId| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
        .unwrap()
    };
    assert!(shows(&mut cx, name("alerts-center")));
    // Newest first: the mod's alert is one row, Coqo's the other.
    let markers = (0..2usize)
        .filter(|&ix: &usize| shows(&mut cx, ElementId::from(("alert-mod-marker", ix))))
        .count();
    assert_eq!(markers, 1, "only the mod's row has the marker");

    cx.update(|cx| shell.update(cx, |s, _| s.show_toast_for_tests(core)));
    assert!(shows(&mut cx, name("alerts-toast")));
    assert!(!shows(&mut cx, name("alert-toast-mod-marker")));
    cx.update(|cx| shell.update(cx, |s, _| s.show_toast_for_tests(mine)));
    assert!(shows(&mut cx, name("alerts-toast")));
    assert!(shows(&mut cx, name("alert-toast-mod-marker")));
}

#[test]
fn a_long_alert_list_keeps_its_rows_and_says_which_chat_each_is_about() {
    use coqo_protocol::methods::agents::{AgentState, SessionInfo};

    use crate::activity::AgentActivity;
    // Far more alerts than fit: the rows used to shrink towards their text
    // once the list overflowed (#1212).
    const MANY: usize = 40;
    let mut cx = TestAppContext::single();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        workspace::init(None, cx);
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
    let session = |i: usize| SessionInfo {
        id: SessionId(format!("s-{i}")),
        provider: "scripted".into(),
        workspace: None,
        cwd: "/".into(),
        title: Some(format!("Chat number {i}")),
        state: AgentState::NeedsPermission,
        state_reason: None,
        state_since: None,
        status: None,
        tool_use: Vec::new(),
        worktrees: Vec::new(),
        editor_tools: None,
        editor_tools_reason: None,
        terminal: None,
        skeleton_mode: None,
        walkthrough_mode: None,
        mode: None,
        closed: false,
        created_at: 0,
        updated_at: 0,
        parent: None,
    };
    let alerts: Vec<Alert> = (0..MANY)
        .map(|i| {
            let mut a = alert_of(AlertKind::NeedsYou, Some("Which cache should it use?"));
            a.id = coqo_protocol::methods::alerts::AlertId(i as u64 + 1);
            a.session = Some(SessionId(format!("s-{i}")));
            a.updated_at = i as i64;
            a.created_at = i as i64;
            a
        })
        .collect();
    cx.update(|cx| {
        let activity = AgentActivity::global(cx).unwrap();
        activity.update(cx, |a, cx| {
            a.set_for_tests((0..MANY).map(session).collect(), cx)
        });
        let center = AlertCenter::global(cx).unwrap();
        center.update(cx, |c, cx| c.set_for_tests(alerts, cx));
        shell.update(cx, |s, cx| {
            s.rail().update(cx, |rail, cx| rail.toggle_alerts(cx));
        });
    });
    let rows: Vec<(Bounds<coqo_ui::gpui::Pixels>, bool)> = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            (0..MANY)
                .filter_map(|ix| {
                    let row = window.try_find(super::view::row_id(ix))?.bounds();
                    Some((row, window.try_find(("alert-subject", ix)).is_some()))
                })
                .collect()
        })
        .unwrap();
    assert!(rows.len() > 8, "the list draws its rows: {}", rows.len());
    let height = rows[0].0.size.height;
    for (ix, (row, subject)) in rows.iter().enumerate() {
        assert_eq!(
            row.size.height, height,
            "row {ix} keeps its height: {row:?}"
        );
        assert!(*subject, "row {ix} says which chat it is about");
    }
    for (ix, pair) in rows.windows(2).enumerate() {
        assert!(
            pair[1].0.top() >= pair[0].0.bottom(),
            "row {} overlaps row {ix}",
            ix + 1
        );
    }
    // The subject names the chat, then the alert's own detail.
    let subject = cx.update(|cx| {
        let center = AlertCenter::global(cx).unwrap();
        let alert = center.read(cx).alerts()[0].clone();
        super::view::subject(&alert, cx)
    });
    let subject = subject.unwrap();
    assert!(
        subject.starts_with("Chat number ") && subject.ends_with(" · Which cache should it use?"),
        "{subject}"
    );
}
