// SPDX-License-Identifier: Apache-2.0

//! The chat tab and the CHATS list against a daemon served in-process on a
//! temporary socket: the real workspace service plus the real session
//! manager, with `ScriptedProvider` as the agent.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use coqo_agents::model::{
    AgentQuestion, AgentQuestionKind, PermissionRequestId, QuestionAnswer, QuestionChoice,
};
use coqo_agents::{
    AgentUpdate, ManagerOptions, PermissionAsk, ProviderError, SessionManager, SessionStore,
    StaticProviders,
    model::{
        AgentState, AuthKind, AuthStatus, AvailableCommand, ConfigValue, ContentBlock, McpToolRef,
        PermissionOption, PermissionOptionKind, PermissionOutcome, PlanEntry, PlanEntryStatus,
        ProviderAction, ProviderActionRun, ProviderCapabilities, ProviderStatus, RuleDecision,
        SessionConfigOption, SessionInfo, SetStatusParams, StatusProgress, StatusState, StopReason,
        ToolCall, ToolCallContent, ToolCallId, ToolCallLocation, ToolCallStatus, ToolCallUpdate,
        ToolKind,
    },
    testing::{Call, ScriptedProvider, Step, test_config_options, test_modes},
};
use coqo_client::{DaemonPaths, RuntimeDir};
use coqo_kernel::contrib::{AgentProviderInfo, AgentProviderKind};
use coqo_protocol::{Router, Server, ServerConfig};
use coqo_storage::DataDirs;
use coqo_ui::{
    Appearance,
    dock::store::{LayoutStore as _, MemoryLayoutStore},
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Focusable as _,
        Keystroke, Point, Window, WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};
use tempfile::TempDir;
use tokio::{runtime::Runtime, sync::Notify};

use super::{
    KIND,
    list::ChatList,
    tab::{ChatTab, editor_tools_label},
    transcript::{Entry, NoticeKind},
};
use crate::{
    daemon::{self, DaemonConfig},
    files::editor,
    shell::{DEFAULT_WORKSPACE, Shell},
    workspace::{self, Workspaces},
};

use crate::terminal::backend::Update as TerminalUpdate;
use coqo_protocol::methods::terminal::{ScrollTo, SpawnParams, TermSize, TerminalId, TerminalInfo};
use std::cell::RefCell;

const TIMEOUT: Duration = Duration::from_secs(10);

/// The workspace service and the session manager, served on a socket.
struct TestDaemon {
    // Serves until dropped.
    _runtime: Runtime,
    paths: DaemonPaths,
    manager: SessionManager,
}

impl TestDaemon {
    /// Serve `providers` as `(id, name, agent)`.
    fn start(dir: &Path, providers: &[(&str, &str, &ScriptedProvider)]) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let paths = DaemonPaths::at(dir.join("run"));
        let data = DataDirs::at(dir.join("data"));
        std::fs::create_dir_all(data.root()).unwrap();
        let _entered = runtime.enter();
        let mut registry = StaticProviders::new();
        for (id, name, provider) in providers {
            let info = AgentProviderInfo {
                id: id.parse().unwrap(),
                name: (*name).into(),
                kind: AgentProviderKind::Acp,
                description: None,
            };
            registry = registry.with(info, Arc::new((*provider).clone()));
        }
        let providers = registry;
        let store = SessionStore::open(&data.global_db()).unwrap();
        let manager =
            SessionManager::open(store, Arc::new(providers), ManagerOptions::default()).unwrap();
        let workspaces = Arc::new(coqod::workspace::WorkspaceService::open(data).unwrap());
        let router = coqod::workspace::register(Router::new(), workspaces);
        let router = coqo_agents::rpc::register(router, manager.clone());
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        RuntimeDir::create(paths.runtime_dir()).unwrap();
        let listener = tokio::net::UnixListener::bind(paths.socket()).unwrap();
        runtime.spawn(coqo_protocol::unix::serve_unix(server, listener));
        drop(_entered);
        Self {
            _runtime: runtime,
            paths,
            manager,
        }
    }
}

/// A project folder, a scripted agent and a daemon.
struct Fixture {
    _tmp: TempDir,
    project: PathBuf,
    provider: ScriptedProvider,
    daemon: TestDaemon,
}

impl Fixture {
    fn new(provider: ScriptedProvider) -> Self {
        Self::with_other(provider, None)
    }

    /// `provider` as "fake", and `other` as a second provider, "other".
    fn with_other(provider: ScriptedProvider, other: Option<&ScriptedProvider>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("demo-project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/main.rs"), "fn main() {}\n").unwrap();
        let project = project.canonicalize().unwrap();
        let mut providers = vec![("fake", "Fake agent", &provider)];
        if let Some(other) = other {
            providers.push(("other", "Other agent", other));
        }
        let daemon = TestDaemon::start(tmp.path(), &providers);
        Self {
            _tmp: tmp,
            project,
            provider,
            daemon,
        }
    }

    fn path(&self, rel: &str) -> String {
        self.project.join(rel).to_string_lossy().into_owned()
    }
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

fn open_ui(fixture: &Fixture, store: MemoryLayoutStore) -> Ui {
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
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1440.), px(900.)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            cx.new(|cx| Shell::new(Rc::new(store), DEFAULT_WORKSPACE, window, cx))
        })
        .expect("open shell window")
    });
    let mut ui = Ui { cx, window, shell };
    ui.wait_for("the workspace", |ui| {
        ui.cx
            .read(|cx| Workspaces::global(cx).unwrap().read(cx).current().is_some())
    });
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

    fn press(&mut self, keys: &'static str) {
        self.frame(|window, cx| {
            window.dispatch_keystroke(Keystroke::parse(keys).unwrap(), cx);
        });
    }

    fn chats(&mut self) -> Vec<Entity<ChatTab>> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter(|t| t.kind == KIND)
                .filter_map(|t| dock.tab(t.id)?.downcast::<ChatTab>())
                .collect()
        })
    }

    fn chat(&mut self) -> Entity<ChatTab> {
        self.wait_for("a chat tab", |ui| !ui.chats().is_empty());
        self.chats().remove(0)
    }

    fn entries(&mut self, chat: &Entity<ChatTab>) -> Vec<Entry> {
        self.cx
            .read(|cx| chat.read(cx).transcript().entries.clone())
    }

    fn listed(&mut self) -> Vec<SessionInfo> {
        self.cx
            .read(|cx| ChatList::global(cx).unwrap().read(cx).sessions().to_vec())
    }

    /// Start a chat with Ctrl/Cmd+Shift+N, and wait until it knows its
    /// session's provider. The tab is there before its snapshot and the
    /// providers list, two separate requests, come in; until both are in,
    /// the provider menu, a mention's embedding and an image's check have
    /// nothing to go on (#912, #940).
    fn new_chat(&mut self) -> Entity<ChatTab> {
        self.press(if cfg!(target_os = "macos") {
            "cmd-shift-n"
        } else {
            "ctrl-shift-n"
        });
        let chat = self.chat();
        self.wait_for("the chat in the sidebar", |ui| ui.listed().len() == 1);
        self.wait_for("the session's provider", |ui| {
            ui.cx.read(|cx| chat.read(cx).knows_provider())
        });
        chat
    }

    /// Type a prompt into the composer and press Enter.
    fn send(&mut self, chat: &Entity<ChatTab>, text: &str) {
        let composer = self.cx.read(|cx| chat.read(cx).composer().clone());
        let text = text.to_owned();
        self.frame(|window, cx| {
            composer.update(cx, |c, cx| c.set_text(text, window, cx));
            let focus = composer.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        self.press("enter");
    }

    /// Focus the composer and type `text` at the cursor, as keystrokes do.
    fn type_text(&mut self, chat: &Entity<ChatTab>, text: &str) {
        let composer = self.cx.read(|cx| chat.read(cx).composer().clone());
        self.frame(|window, cx| {
            let focus = composer.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.input(text, cx);
        });
        self.cx.run_until_parked();
    }

    fn composer_text(&mut self, chat: &Entity<ChatTab>) -> String {
        let composer = self.cx.read(|cx| chat.read(cx).composer().clone());
        self.cx.read(|cx| composer.read(cx).text(cx))
    }

    fn shows(&mut self, id: &str) -> bool {
        let id = name(id);
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn agent_text(&mut self, chat: &Entity<ChatTab>) -> String {
        self.entries(chat)
            .iter()
            .filter_map(|e| match e {
                Entry::Agent { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    fn entry_index(&mut self, chat: &Entity<ChatTab>, f: impl Fn(&Entry) -> bool) -> usize {
        self.entries(chat)
            .iter()
            .position(f)
            .expect("the entry is in the transcript")
    }
}

fn name(id: &str) -> ElementId {
    ElementId::Name(id.to_owned().into())
}

fn chunk(text: &str) -> Step {
    Step::Update(AgentUpdate::AgentMessageChunk(ContentBlock::text(text)))
}

fn running(ui: &mut Ui, chat: &Entity<ChatTab>) -> bool {
    ui.cx.read(|cx| chat.read(cx).transcript().running)
}

impl Ui {
    fn click(&mut self, id: &str) {
        let id = name(id);
        self.frame(|window, cx| window.click(id, cx));
    }

    /// The session the dock shows, when it shows a chat.
    fn shown_chat(&mut self) -> Option<String> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            let tab = dock.tab(dock.active_tab()?)?;
            (tab.kind(cx) == KIND)
                .then(|| tab.key(cx))
                .flatten()
                .map(Into::into)
        })
    }
}

/// With a folder open and nothing in the tab area, the empty state starts a
/// chat, and the new chat is the tab shown.
#[test]
fn the_empty_tab_area_starts_a_chat_and_shows_it() {
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    ui.wait_for("the empty state's new-chat button", |ui| {
        ui.shows("empty-state-new-chat")
    });

    ui.click("empty-state-new-chat");
    ui.wait_for("the new chat, shown", |ui| {
        let listed = ui.listed();
        listed.len() == 1 && ui.shown_chat().as_deref() == Some(listed[0].id.0.as_str())
    });
    assert!(!ui.shows("empty-state"));
}

/// The kinds of the dock's tabs, in order.
fn tab_kinds(ui: &mut Ui) -> Vec<String> {
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    ui.cx.read(|cx| {
        dock.read(cx)
            .tree()
            .tabs()
            .into_iter()
            .map(|t| t.kind.clone())
            .collect()
    })
}

/// While the agent starts (which can take seconds), the new chat's tab is
/// already open and shown; then the chat takes its place.
#[test]
fn a_new_chat_shows_its_tab_while_the_agent_starts() {
    let gate = Arc::new(Notify::new());
    let fixture = Fixture::new(ScriptedProvider::new().hold_start(gate.clone()));
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());

    ui.click("chat-new");
    ui.wait_for("the starting tab", |ui| ui.shows("chat-starting"));
    assert_eq!(tab_kinds(&mut ui), [super::starting::KIND]);
    assert!(ui.chats().is_empty());

    gate.notify_one();
    ui.wait_for("the chat in its place", |ui| {
        let listed = ui.listed();
        listed.len() == 1 && ui.shown_chat().as_deref() == Some(listed[0].id.0.as_str())
    });
    assert_eq!(tab_kinds(&mut ui), [KIND]);
    assert!(!ui.shows("chat-starting"));
}

/// A chat that can't start closes its starting tab and says why under CHATS.
#[test]
fn a_chat_that_cant_start_closes_its_starting_tab() {
    let fixture = Fixture::new(
        ScriptedProvider::new().fail_start(ProviderError::Failed("no agent here".into())),
    );
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());

    ui.click("chat-new");
    ui.wait_for("the error under CHATS", |ui| {
        ui.cx
            .read(|cx| ChatList::global(cx).unwrap().read(cx).error().is_some())
    });
    ui.wait_for("no tabs", |ui| tab_kinds(ui).is_empty());
    assert!(ui.shows("empty-state"));
}

/// The + next to CHATS opens each chat it starts, even with another shown.
#[test]
fn the_plus_beside_chats_opens_the_chat_it_starts() {
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());

    ui.click("chat-new");
    ui.wait_for("the first chat, shown", |ui| {
        let listed = ui.listed();
        listed.len() == 1 && ui.shown_chat().as_deref() == Some(listed[0].id.0.as_str())
    });
    let first = ui.listed()[0].id.0.clone();

    ui.click("chat-new");
    ui.wait_for("the second chat, shown", |ui| {
        ui.listed().len() == 2 && ui.shown_chat().is_some_and(|s| s != first)
    });
    assert_eq!(ui.chats().len(), 2);
}

#[test]
fn streams_the_agent_reply_into_the_tab_and_the_sidebar() {
    // About the panel's cards: the panel is shown, as for a user who
    // keeps it open.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    let next = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn([
        Step::Update(AgentUpdate::AgentThoughtChunk(ContentBlock::text(
            "Reading the code",
        ))),
        chunk("Hello"),
        Step::Update(AgentUpdate::Plan(vec![PlanEntry {
            content: "Say hello".into(),
            priority: Default::default(),
            status: PlanEntryStatus::InProgress,
        }])),
        Step::Wait(next.clone()),
        chunk(", **world**"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    assert_eq!(ui.listed()[0].provider, "fake");

    ui.send(&chat, "Say hello");
    ui.wait_for("the first chunk and the plan", |ui| {
        ui.agent_text(&chat) == "Hello"
            && ui.cx.read(|cx| !chat.read(cx).transcript().plan.is_empty())
    });
    assert!(running(&mut ui, &chat));
    // The user's prompt, the turn's header, the thought and the message.
    let entries = ui.entries(&chat);
    assert!(
        matches!(&entries[0], Entry::User { content } if content == &[ContentBlock::text("Say hello")]),
        "{entries:?}"
    );
    assert!(matches!(entries[2], Entry::Thought { .. }), "{entries:?}");
    let agent = ui.entry_index(&chat, |e| matches!(e, Entry::Agent { .. }));
    ui.frame(|window, _| {
        assert!(window.try_find(("chat-agent", agent)).is_some());
        assert!(
            window.try_find("chat-stop").is_some(),
            "Stop shows while running"
        );
        assert!(window.try_find(("chat-plan-entry", 0usize)).is_some());
    });
    // The composer was cleared on send.
    let composer = ui.cx.read(|cx| chat.read(cx).composer().clone());
    assert_eq!(ui.cx.read(|cx| composer.read(cx).text(cx)), "");

    next.notify_one();
    ui.wait_for("the rest of the reply", |ui| {
        ui.agent_text(&chat) == "Hello, **world**" && !running(ui, &chat)
    });
    ui.wait_for("the done dot", |ui| {
        ui.listed()[0].state == AgentState::Done
    });
    let row = format!("chat-row-{}", ui.listed()[0].id);
    ui.frame(|window, _| {
        assert!(window.try_find("chat-send").is_some());
        assert!(window.try_find(name(&row)).is_some(), "the sidebar row");
    });
    // The thought starts collapsed and expands on click.
    ui.frame(|window, cx| window.click(("chat-thought", 2usize), cx));
    ui.frame(|window, _| {
        assert!(window.try_find(("chat-thought-body", 2usize)).is_some());
    });
}

/// #760: while a prompt is on its way, Send turns into a spinning "Sending"
/// that takes no second prompt; it goes back once the turn has started.
#[test]
fn send_spins_while_the_prompt_is_on_its_way() {
    let fixture = Fixture::new(ScriptedProvider::new().turn([Step::Stop(StopReason::EndTurn)]));
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.frame(|_, cx| chat.update(cx, |c, cx| c.set_sending(true, cx)));
    ui.frame(|window, _| {
        assert!(window.try_find("chat-sending").is_some());
        assert!(window.try_find("chat-send").is_none());
    });
    // Enter while sending doesn't send twice: the message is queued (#764).
    ui.send(&chat, "Twice");
    assert_eq!(ui.composer_text(&chat), "");
    assert_eq!(ui.cx.read(|cx| chat.read(cx).queued()), ["Twice"]);
    assert!(ui.entries(&chat).is_empty());

    ui.frame(|_, cx| chat.update(cx, |c, cx| c.set_sending(false, cx)));
    ui.press("up");
    assert_eq!(ui.composer_text(&chat), "Twice");
    ui.press("enter");
    ui.wait_for("the turn to end", |ui| {
        !ui.entries(&chat).is_empty() && !running(ui, &chat)
    });
    ui.wait_for("sending to clear", |ui| {
        ui.cx.read(|cx| !chat.read(cx).sending())
    });
    ui.frame(|window, _| {
        assert!(window.try_find("chat-send").is_some());
        assert!(window.try_find("chat-sending").is_none());
    });
}

#[test]
fn the_session_panel_says_whether_the_editor_tools_are_connected() {
    // About the panel's cards: the panel is shown, as for a user who
    // keeps it open.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    // The test daemon gives agents no coqo-editor server, as with
    // `COQO_EDITOR_MCP=0`: once the agent runs, the tools show as off.
    let fixture = Fixture::new(ScriptedProvider::new().turn([Step::Stop(StopReason::EndTurn)]));
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Explain this");
    ui.wait_for("the editor tools line", |ui| {
        ui.cx
            .read(|cx| chat.read(cx).editor_tools_line(cx))
            .as_deref()
            == Some("Editor tools: off")
    });
    ui.frame(|window, _| {
        assert!(window.try_find("chat-editor-tools").is_some());
    });

    // What a daemon with the server reports.
    use coqo_agents::model::EditorTools;
    let mut info = fixture_info();
    assert_eq!(editor_tools_label(&info), None, "not started yet");
    for (tools, line) in [
        (EditorTools::Connected, "Editor tools: connected"),
        (EditorTools::Disconnected, "Editor tools: not connected"),
        (EditorTools::Failed, "Editor tools: failed"),
    ] {
        info.editor_tools = Some(tools);
        assert_eq!(editor_tools_label(&info).as_deref(), Some(line));
    }
    info.editor_tools_reason = Some("spawn ENOENT".into());
    assert_eq!(
        editor_tools_label(&info).as_deref(),
        Some("Editor tools: failed · spawn ENOENT")
    );
}

/// A session's info, with no editor tools status.
fn fixture_info() -> SessionInfo {
    serde_json::from_value(serde_json::json!({
        "id": "s-1", "provider": "fake", "workspace": "ws-1", "cwd": "/w",
        "state": "idle", "closed": false, "createdAt": 0, "updatedAt": 0,
    }))
    .unwrap()
}

#[test]
fn the_session_panel_counts_the_coqo_tools_the_agent_used() {
    // About the panel's cards: the panel is shown, as for a user who
    // keeps it open.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    // `mcp`: the provider says which `coqo-editor` tool it is, as Claude's
    // hook does (#1051).
    let call = |id: &str, name: &str, mcp: Option<&str>| {
        Step::Update(AgentUpdate::ToolCall(ToolCall {
            id: ToolCallId(id.into()),
            title: name.into(),
            name: Some(name.into()),
            mcp: mcp.map(|tool| McpToolRef {
                server: "coqo-editor".into(),
                tool: tool.into(),
            }),
            kind: ToolKind::Other,
            status: ToolCallStatus::Completed,
            ..Default::default()
        }))
    };
    let provider = ScriptedProvider::new().turn([
        call("t1", "editor_context", Some("editor_context")),
        call("t2", "Read", None),
        call("t3", "set_status", Some("set_status")),
        call("t4", "set_status", Some("set_status")),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.frame(|window, _| {
        assert!(window.try_find("chat-tool-use").is_none(), "no tools yet");
    });
    ui.send(&chat, "Explain this");
    let line = "Coqo tools: set_status 2 · editor_context 1";
    ui.wait_for("the tool-use line", |ui| {
        ui.cx.read(|cx| chat.read(cx).tool_use_line(cx)).as_deref() == Some(line)
    });
    ui.frame(|window, _| {
        assert!(window.try_find("chat-tool-use").is_some());
    });
}

/// A call as an agent reports it, with no Claude shapes: ACP's kind and
/// status, plus the neutral fields the ACP host fills in.
fn reported(id: &str, title: &str, kind: ToolKind, status: ToolCallStatus) -> ToolCall {
    ToolCall {
        id: ToolCallId(id.into()),
        title: title.into(),
        kind,
        status,
        ..Default::default()
    }
}

fn completed(id: &str) -> Step {
    Step::Update(AgentUpdate::ToolCallUpdate(ToolCallUpdate {
        id: ToolCallId(id.into()),
        status: Some(ToolCallStatus::Completed),
        ..ToolCallUpdate::default()
    }))
}

/// #603: a long command is a live row (a spinner, its elapsed time on the
/// tab's clock, the last lines of its output); a subagent's calls show in
/// the row of the call that started it; a call still running when the turn
/// ends stays as a background row. The output shows as a terminal block
/// with its exit code when expanded (#212).
#[test]
fn long_commands_subagents_and_background_jobs_show_live() {
    use coqo_agents::model::{ToolExit, ToolOutput, ToolOutputUpdate};
    let release = Arc::new(Notify::new());
    let child = ToolCall {
        parent: Some(ToolCallId("task".into())),
        ..reported(
            "read",
            "Read src/lib.rs",
            ToolKind::Read,
            ToolCallStatus::InProgress,
        )
    };
    let provider = ScriptedProvider::new().turn([
        Step::Update(AgentUpdate::ToolCall(ToolCall {
            output: Some(ToolOutput {
                text: "\u{1b}[32mCompiling\u{1b}[0m shop\nCompiling core\nRunning tests\n".into(),
                exit: None,
            }),
            ..reported(
                "build",
                "cargo test",
                ToolKind::Execute,
                ToolCallStatus::InProgress,
            )
        })),
        Step::Update(AgentUpdate::ToolCall(reported(
            "task",
            "Find the TODOs",
            ToolKind::Think,
            ToolCallStatus::InProgress,
        ))),
        Step::Update(AgentUpdate::ToolCall(child)),
        // A plain agent's background job: still `in_progress` at the end.
        Step::Update(AgentUpdate::ToolCall(reported(
            "dev",
            "npm run dev",
            ToolKind::Execute,
            ToolCallStatus::InProgress,
        ))),
        Step::Wait(release.clone()),
        Step::Update(AgentUpdate::ToolCallUpdate(ToolCallUpdate {
            id: ToolCallId("build".into()),
            status: Some(ToolCallStatus::Failed),
            output: Some(ToolOutputUpdate {
                text: "test result: FAILED\n".into(),
                replace: false,
                exit: Some(ToolExit { code: Some(101) }),
            }),
            ..ToolCallUpdate::default()
        })),
        completed("read"),
        Step::Update(AgentUpdate::ToolCallUpdate(ToolCallUpdate {
            id: ToolCallId("task".into()),
            status: Some(ToolCallStatus::Completed),
            content: Some(vec![ToolCallContent::Content {
                content: ContentBlock::text("Found **two** TODOs."),
            }]),
            ..ToolCallUpdate::default()
        })),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Run the tests and look for TODOs");
    let tool = |ui: &mut Ui, id: &str| {
        ui.entries(&chat)
            .iter()
            .enumerate()
            .find_map(|(ix, e)| match e {
                Entry::Tool(t) if t.call.id.0 == id => Some((ix, (**t).clone())),
                _ => None,
            })
    };
    ui.wait_for("the running calls", |ui| {
        tool(ui, "dev").is_some() && tool(ui, "task").is_some_and(|(_, t)| t.children.len() == 1)
    });
    // The subagent's call is in the Task call's row, not a row of its own.
    assert!(tool(&mut ui, "read").is_none());
    let (build, entry) = tool(&mut ui, "build").unwrap();
    let (task, _) = tool(&mut ui, "task").unwrap();
    let (dev, _) = tool(&mut ui, "dev").unwrap();
    let start = entry.started_at.expect("the daemon stamps the call");
    ui.cx
        .update(|cx| chat.update(cx, |tab, _| tab.set_clock(start + 75_000)));
    assert_eq!(
        ui.cx.read(|cx| chat.read(cx).tool_live_label(build)),
        Some("running · 1m 15s".into())
    );
    ui.frame(|window, _| {
        assert!(window.try_find(("chat-tool-live", build)).is_some());
        assert!(window.try_find(("chat-tool-tail", build)).is_some());
        assert!(window.try_find(("chat-tool-calls", task)).is_some());
        assert!(window.try_find(("chat-tool-live", task)).is_some());
        // The subagent's latest call under its running row.
        assert!(
            window
                .try_find(name(&format!("chat-tool-child-{task}-0")))
                .is_some()
        );
    });

    release.notify_one();
    ui.wait_for("the end of the turn", |ui| !running(ui, &chat));
    assert_eq!(ui.cx.read(|cx| chat.read(cx).tool_live_label(build)), None);
    let dev_label = ui.cx.read(|cx| chat.read(cx).tool_live_label(dev));
    assert!(
        dev_label
            .as_deref()
            .is_some_and(|l| l.starts_with("in background · ")),
        "{dev_label:?}"
    );
    ui.frame(|window, _| {
        assert!(window.try_find(("chat-tool-tail", build)).is_none());
        assert!(window.try_find(("chat-tool-live", task)).is_none());
        assert!(window.try_find(("chat-tool-live", dev)).is_some());
    });
    let (_, entry) = tool(&mut ui, "build").unwrap();
    let output = entry.call.output.unwrap();
    assert_eq!(output.exit, Some(ToolExit { code: Some(101) }));
    assert!(output.text.ends_with("test result: FAILED\n"));

    // Expanded: the output as a terminal block, the subagent's calls and
    // its report.
    ui.frame(|window, cx| window.click(("chat-tool", build), cx));
    ui.frame(|window, cx| window.click(("chat-tool", task), cx));
    ui.frame(|window, _| {
        assert!(window.try_find(("chat-tool-output", build)).is_some());
        assert!(window.try_find(("chat-subagent", task)).is_some());
        assert!(window.try_find(("chat-subagent-report", task)).is_some());
    });
}

#[test]
fn tool_calls_show_their_diff_and_open_their_files() {
    let provider = ScriptedProvider::new();
    let fixture = Fixture::new(provider);
    let main = fixture.path("src/main.rs");
    fixture.provider.push_turn([
        Step::Update(AgentUpdate::ToolCall(ToolCall {
            id: ToolCallId("t1".into()),
            title: "Edit src/main.rs".into(),
            name: None,
            kind: ToolKind::Edit,
            status: ToolCallStatus::InProgress,
            content: vec![ToolCallContent::Diff {
                path: main.clone(),
                old_text: Some("fn main() {}\n".into()),
                new_text: "fn main() {\n    println!(\"hi\");\n}\n".into(),
            }],
            locations: vec![ToolCallLocation {
                path: main.clone(),
                line: Some(2),
            }],
            raw_input: None,
            raw_output: None,
            ..Default::default()
        })),
        Step::Update(AgentUpdate::ToolCallUpdate(ToolCallUpdate {
            id: ToolCallId("t1".into()),
            status: Some(ToolCallStatus::Completed),
            ..ToolCallUpdate::default()
        })),
        Step::Stop(StopReason::EndTurn),
    ]);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Print hi");
    ui.wait_for("the tool call", |ui| {
        ui.entries(&chat)
            .iter()
            .any(|e| matches!(e, Entry::Tool(t) if t.call.status == ToolCallStatus::Completed))
    });
    let ix = ui.entry_index(&chat, |e| matches!(e, Entry::Tool(_)));
    let Entry::Tool(tool) = ui.entries(&chat)[ix].clone() else {
        unreachable!()
    };
    assert_eq!(tool.counts(), (3, 1));
    let location = format!("chat-location-{ix}-0");
    ui.frame(|window, _| {
        assert!(
            window.try_find(name(&location)).is_none(),
            "the card starts collapsed"
        );
    });

    // Expand the card, then follow the location into a file tab.
    ui.frame(|window, cx| window.click(("chat-tool", ix), cx));
    ui.frame(|window, cx| window.click(name(&location), cx));
    let ws = ui.cx.read(|cx| {
        Workspaces::global(cx)
            .unwrap()
            .read(cx)
            .current()
            .unwrap()
            .clone()
    });
    let key = editor::key(&ws.id, ws.roots[0].id, "src/main.rs");
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    ui.wait_for("the file tab", |ui| {
        ui.cx
            .read(|cx| dock.read(cx).find_tab(editor::KIND, &key, cx).is_some())
    });
}

#[test]
fn the_agents_status_shows_in_the_panel_the_list_and_the_tab() {
    // About the panel's cards: the panel is shown, as for a user who
    // keeps it open.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    let next = Arc::new(Notify::new());
    let provider =
        ScriptedProvider::new().turn([Step::Wait(next.clone()), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.frame(|window, _| {
        assert!(window.try_find("chat-status").is_some(), "the status card");
        assert!(window.try_find("chat-status-progress").is_none());
    });
    ui.send(&chat, "Fix the tests");
    ui.wait_for("the turn", |ui| running(ui, &chat));
    let id = ui.listed()[0].id.clone();
    let set = |status: &str, state, progress| SetStatusParams {
        session: id.clone(),
        status: status.into(),
        state,
        progress,
    };

    // The agent reports progress: the panel, the list row and the tab follow.
    fixture
        .daemon
        .manager
        .set_status(set(
            "Running the tests",
            None,
            Some(StatusProgress {
                current: 2,
                total: 5,
            }),
        ))
        .unwrap();
    ui.wait_for("the status line", |ui| {
        ui.cx.read(|cx| chat.read(cx).status_line(cx)).as_deref()
            == Some("Running the tests · 2 of 5")
    });
    ui.frame(|window, _| {
        assert!(window.try_find("chat-status-text").is_some());
        assert!(window.try_find("chat-status-progress").is_some());
        assert!(window.try_find(("chat-row-status", 0usize)).is_some());
        assert!(
            window.try_find("chat-tab-badge").is_none(),
            "working needs no badge"
        );
    });
    let row = crate::chat::status_line(&ui.listed()[0]);
    assert_eq!(row.as_deref(), Some("Running the tests · 2 of 5"));
    // The row is one line (#1164): the progress on its right, the whole
    // status line in its tooltip.
    let p = coqo_ui::Palette::DARK;
    assert_eq!(
        crate::chat::list::short_status(&ui.listed()[0], &p),
        "2 of 5"
    );
    let row_id = coqo_ui::gpui::ElementId::Name(format!("chat-row-{}", ui.listed()[0].id).into());
    ui.frame(|window, _| {
        let row = window.find(row_id.clone()).bounds();
        let status = window.find(("chat-row-status", 0usize)).bounds();
        assert!(row.size.height <= px(30.), "{row:?}");
        assert!(row.contains(&status.center()), "on the row's line");
    });
    ui.frame(|window, cx| window.hover(row_id.clone(), cx));
    ui.cx.executor().advance_clock(Duration::from_secs(1));
    ui.cx.run_until_parked();
    ui.frame(|window, _| {
        let tip = window.find("tooltip").label().map(str::to_owned);
        assert!(
            tip.as_deref()
                .is_some_and(|t| t.ends_with("\nRunning the tests · 2 of 5")),
            "{tip:?}"
        );
    });

    // Blocked: the tab asks for attention, the row says why.
    fixture
        .daemon
        .manager
        .set_status(set("Need DATABASE_URL", Some(StatusState::Blocked), None))
        .unwrap();
    ui.wait_for("blocked", |ui| ui.listed()[0].state == AgentState::Blocked);
    ui.frame(|window, _| {
        assert!(
            window.try_find("chat-tab-badge").is_some(),
            "the blocked badge"
        );
        assert!(window.try_find("chat-status-progress").is_none());
    });
    assert_eq!(
        crate::chat::status_line(&ui.listed()[0]).as_deref(),
        Some("Need DATABASE_URL")
    );

    // The turn ends: blocked stays, with its status.
    next.notify_one();
    ui.wait_for("the end of the turn", |ui| !running(ui, &chat));
    assert_eq!(ui.listed()[0].state, AgentState::Blocked);
    assert_eq!(
        ui.cx.read(|cx| chat.read(cx).status_line(cx)).as_deref(),
        Some("Need DATABASE_URL")
    );
}

#[test]
fn a_tool_calls_terminal_opens_in_a_terminal_tab() {
    let fixture = Fixture::new(ScriptedProvider::new());
    fixture.provider.push_turn([
        Step::Update(AgentUpdate::ToolCall(ToolCall {
            id: ToolCallId("t1".into()),
            title: "cargo test".into(),
            name: None,
            kind: ToolKind::Execute,
            status: ToolCallStatus::InProgress,
            // An agent's `terminal/create`, mapped to daemon terminal 7.
            content: vec![ToolCallContent::Terminal {
                terminal_id: "7".into(),
            }],
            locations: vec![],
            raw_input: None,
            raw_output: None,
            ..Default::default()
        })),
        Step::Stop(StopReason::EndTurn),
    ]);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    ui.cx.update(|cx| {
        let handle = crate::daemon::Daemon::global(cx).unwrap().read(cx).handle();
        crate::terminal::init(Rc::new(crate::terminal::DaemonBackend::new(handle)), cx);
    });
    let chat = ui.new_chat();
    ui.send(&chat, "Run the tests");
    ui.wait_for("the tool call", |ui| {
        ui.entries(&chat)
            .iter()
            .any(|e| matches!(e, Entry::Tool(_)))
    });
    let ix = ui.entry_index(&chat, |e| matches!(e, Entry::Tool(_)));
    // The link shows on the collapsed card.
    let link = format!("chat-terminal-{ix}-0");
    ui.wait_for("the terminal link", |ui| ui.shows(&link));

    ui.frame(|window, cx| window.click(name(&link), cx));
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    let terminal_tab = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            dock.read(cx)
                .find_tab(crate::terminal::KIND, "terminal:7", cx)
        })
    };
    ui.wait_for("the terminal tab", |ui| terminal_tab(ui).is_some());
    let active = ui.cx.read(|cx| dock.read(cx).active_tab());
    assert_eq!(active, terminal_tab(&mut ui), "it is in front");
}

fn ask() -> PermissionAsk {
    PermissionAsk {
        title: "Run cargo test".into(),
        tool_call: None,
        options: vec![
            PermissionOption {
                id: "reject".into(),
                name: "Deny".into(),
                kind: PermissionOptionKind::RejectOnce,
            },
            PermissionOption {
                id: "allow-once".into(),
                name: "Allow once".into(),
                kind: PermissionOptionKind::AllowOnce,
            },
        ],
        questions: Vec::new(),
    }
}

#[test]
fn permission_buttons_answer_with_the_chosen_option() {
    let provider = ScriptedProvider::new().turn([
        Step::Permission(ask()),
        chunk("Tests pass"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Run the tests");
    ui.wait_for("the permission request", |ui| {
        ui.entries(&chat)
            .iter()
            .any(|e| matches!(e, Entry::Permission { outcome: None, .. }))
    });
    ui.wait_for("the needs-permission dot", |ui| {
        ui.listed()[0].state == AgentState::NeedsPermission
    });
    ui.frame(|window, _| {
        assert!(
            window.try_find("chat-tab-badge").is_some(),
            "the tab says it needs you"
        );
        // With the session panel closed, the summary row says it too.
        assert!(window.try_find("chat-session-panel").is_none());
        assert!(
            window.try_find("chat-summary-state").is_some(),
            "the row's state chip"
        );
    });
    let ix = ui.entry_index(&chat, |e| matches!(e, Entry::Permission { .. }));
    let button = format!("chat-permission-{ix}-allow-once");
    ui.frame(|window, cx| window.click(name(&button), cx));
    ui.wait_for("the answer", |ui| ui.agent_text(&chat) == "Tests pass");
    assert!(!ui.shows("chat-summary-state"), "answered: no chip");
    assert_eq!(
        fixture.provider.outcomes(),
        [PermissionOutcome::Selected {
            option_id: "allow-once".into()
        }]
    );
    assert!(matches!(
        &ui.entries(&chat)[ix],
        Entry::Permission { outcome: Some(PermissionOutcome::Selected { option_id }), .. }
            if option_id == "allow-once"
    ));
}

/// A request to run `command`, as an ACP agent sends it, with every kind
/// of option.
fn run(id: &str, command: &str) -> Step {
    let option = |id: &str, name: &str, kind| PermissionOption {
        id: id.into(),
        name: name.into(),
        kind,
    };
    Step::Permission(PermissionAsk {
        title: format!("`{command}`"),
        tool_call: Some(ToolCallUpdate {
            id: ToolCallId(id.into()),
            kind: Some(ToolKind::Execute),
            raw_input: Some(coqo_ui::serde_json::json!({ "command": command })),
            ..ToolCallUpdate::default()
        }),
        options: vec![
            option("reject", "Deny", PermissionOptionKind::RejectOnce),
            option("always", "Always allow", PermissionOptionKind::AllowAlways),
            option("allow-once", "Allow once", PermissionOptionKind::AllowOnce),
        ],
        questions: Vec::new(),
    })
}

fn selected(option: &str) -> PermissionOutcome {
    PermissionOutcome::Selected {
        option_id: option.into(),
    }
}

fn pending(ui: &mut Ui, chat: &Entity<ChatTab>) -> Option<usize> {
    ui.entries(chat)
        .iter()
        .position(|e| matches!(e, Entry::Permission { outcome: None, .. }))
}

/// The chat's turns have ended: one has shown (a `TurnStart` entry) and
/// none runs. Right after `send` the prompt is still on its way, so
/// `running` alone is false before the turn starts (#1139). The daemon
/// records a prompt and its `TurnStarted` together, and `TurnEnded` comes
/// after them on the same stream. A later turn needs its own output waited
/// for first: the earlier `TurnStart` already shows.
fn turns_ended(ui: &mut Ui, chat: &Entity<ChatTab>) {
    ui.wait_for("the turn's end", |ui| {
        let started = ui
            .entries(chat)
            .iter()
            .any(|e| matches!(e, Entry::TurnStart { .. }));
        started && !running(ui, chat)
    });
}

#[test]
fn focus_jumps_to_a_permission_request_and_enter_or_esc_answer_it() {
    let provider = ScriptedProvider::new()
        .turn([run("t1", "cargo test -p shop"), chunk("Tests pass")])
        .turn([run("t2", "cargo publish"), chunk("Not published")]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();

    ui.send(&chat, "Run the tests");
    ui.wait_for("the permission card", |ui| pending(ui, &chat).is_some());
    let ix = pending(&mut ui, &chat).unwrap();
    ui.wait_for("the focus on the card", |ui| {
        let chat = chat.clone();
        ui.frame(|window, cx| chat.read(cx).permission_focused(window))
    });
    ui.frame(|window, _| {
        assert!(
            window.try_find(("chat-permission-command", ix)).is_some(),
            "the command is previewed"
        );
    });
    ui.press("enter");
    ui.wait_for("the answer", |ui| ui.agent_text(&chat) == "Tests pass");
    turns_ended(&mut ui, &chat);
    ui.wait_for("the focus back in the composer", |ui| {
        let chat = chat.clone();
        ui.frame(|window, cx| {
            let composer = chat.read(cx).composer().read(cx).focus_handle(cx);
            composer.is_focused(window)
        })
    });

    ui.send(&chat, "Publish it");
    ui.wait_for("the second card", |ui| pending(ui, &chat).is_some());
    ui.wait_for("the focus on the card", |ui| {
        let chat = chat.clone();
        ui.frame(|window, cx| chat.read(cx).permission_focused(window))
    });
    ui.press("escape");
    ui.wait_for("the second answer", |ui| {
        ui.agent_text(&chat) == "Tests pass|Not published"
    });
    assert_eq!(
        fixture.provider.outcomes(),
        [selected("allow-once"), selected("reject")],
        "Enter allows once and Esc denies once, by kind; the turn goes on"
    );
}

#[test]
fn a_remembered_rule_answers_the_next_matching_request_without_a_card() {
    // About the panel's cards: the panel is shown, as for a user who
    // keeps it open.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    let provider = ScriptedProvider::new()
        .turn([run("t1", "cargo test -p shop"), chunk("one")])
        .turn([run("t2", "cargo test"), chunk("two")])
        .turn([run("t3", "cargo build"), chunk("three")])
        .turn([run("t4", "cargo test --release"), chunk("four")]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.wait_for("the panel", |ui| ui.shows("chat-session-cards"));
    assert!(
        !ui.shows("chat-rules"),
        "no rules, no card: the panel doesn't list an empty set"
    );

    // Asked: tick "remember for this workspace", then allow once.
    ui.send(&chat, "Run the tests");
    ui.wait_for("the permission card", |ui| pending(ui, &chat).is_some());
    let ix = pending(&mut ui, &chat).unwrap();
    let remember = format!("chat-permission-{ix}-remember");
    ui.wait_for("the remember box", |ui| ui.shows(&remember));
    ui.frame(|window, cx| window.click(name(&remember), cx));
    let allow = format!("chat-permission-{ix}-allow-once");
    ui.frame(|window, cx| window.click(name(&allow), cx));
    ui.wait_for("the answer", |ui| ui.agent_text(&chat) == "one");
    ui.wait_for("the rule in the panel", |ui| {
        let chat = chat.clone();
        ui.cx.read(|cx| chat.read(cx).rules().len() == 1)
    });
    let rule = ui.cx.read(|cx| chat.read(cx).rules()[0].clone());
    assert_eq!(
        (rule.tool, rule.pattern.as_str(), rule.decision),
        (ToolKind::Execute, "cargo test", RuleDecision::Allow)
    );
    ui.wait_for("the rule's row", |ui| {
        ui.frame(|window, _| window.try_find(("chat-rule", rule.id.0)).is_some())
    });
    assert!(ui.shows("chat-rules-note"), "the list says what it is");
    assert!(matches!(
        &ui.entries(&chat)[ix],
        Entry::Permission { remembered: Some(r), .. } if r.id == rule.id
    ));
    turns_ended(&mut ui, &chat);

    // The next matching request never shows a card.
    ui.send(&chat, "Again");
    ui.wait_for("the answer", |ui| ui.agent_text(&chat) == "one|two");
    let auto = ui.entry_index(
        &chat,
        |e| matches!(e, Entry::Permission { by_rule: Some(r), .. } if r.id == rule.id),
    );
    ui.frame(|window, _| {
        assert!(
            window.try_find(("chat-permission-auto", auto)).is_none(),
            "a rule-answered request leaves no note in the chat"
        );
    });
    assert!(ui.listed()[0].state != AgentState::NeedsPermission);

    // Another command is still asked.
    ui.send(&chat, "Build");
    ui.wait_for("the third card", |ui| pending(ui, &chat).is_some());
    let ix = pending(&mut ui, &chat).unwrap();
    ui.wait_for("the needs-permission dot", |ui| {
        ui.listed()[0].state == AgentState::NeedsPermission
    });
    let button = format!("chat-permission-{ix}-always");
    ui.frame(|window, cx| window.click(name(&button), cx));
    ui.wait_for("the answer", |ui| ui.agent_text(&chat) == "one|two|three");

    // Deleted from the panel, the rule no longer answers.
    ui.frame(|window, cx| window.click(("chat-rule-delete", rule.id.0), cx));
    ui.wait_for("the rule gone", |ui| {
        let chat = chat.clone();
        ui.cx.read(|cx| chat.read(cx).rules().is_empty())
    });
    ui.wait_for("the card gone", |ui| !ui.shows("chat-rules"));
    turns_ended(&mut ui, &chat);
    ui.send(&chat, "Release");
    ui.wait_for("the fourth card", |ui| pending(ui, &chat).is_some());
    assert_eq!(
        fixture.provider.outcomes(),
        [
            selected("allow-once"),
            selected("allow-once"),
            selected("always"),
        ],
        "the provider's own \"always\" option goes to the agent unchanged"
    );
}

/// The context meter measures to where the session's provider
/// auto-compacts, as its setting says, and follows the setting live (#602).
#[test]
fn the_context_meter_follows_the_providers_auto_compact_setting() {
    use coqo_protocol::methods::agents::{Usage, auto_compact_setting};
    let provider = ScriptedProvider::new().turn([
        Step::Update(AgentUpdate::Usage(Usage {
            used_tokens: Some(124_000),
            context_size: Some(1_000_000),
            ..Default::default()
        })),
        chunk("Done"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Go");
    let meter = |ui: &mut Ui| {
        let chat = chat.clone();
        ui.cx.read(|cx| chat.read(cx).context_meter(cx))
    };
    ui.wait_for("the usage", |ui| meter(ui).0.is_some());
    // Nothing set: the full window.
    let (label, tip) = meter(&mut ui);
    assert_eq!(label.as_deref(), Some("12% of 1M"));
    assert!(
        tip.unwrap()
            .contains("the context window the agent reports")
    );
    // Another provider's setting is not this one's.
    ui.cx.update(|cx| {
        crate::settings::set_local(cx, &auto_compact_setting("other"), "10%");
    });
    assert_eq!(meter(&mut ui).0.as_deref(), Some("12% of 1M"));
    ui.cx.update(|cx| {
        crate::settings::set_local(cx, &auto_compact_setting("fake"), "20%");
    });
    let (label, tip) = meter(&mut ui);
    assert_eq!(label.as_deref(), Some("62% of 200k"));
    let tip = tip.unwrap();
    assert!(
        tip.contains("before auto-compaction. Limit: auto-compact at 20% of the 1M window"),
        "{tip}"
    );
}

/// The meter is in the composer's row, and a charge on an API key stands
/// beside it (#1234).
#[test]
fn an_api_key_charge_stands_beside_the_meter_in_the_composer() {
    use coqo_protocol::methods::agents::{Cost, Usage};
    let provider = ScriptedProvider::new().turn([
        Step::Update(AgentUpdate::AuthStatus(AuthStatus {
            kind: AuthKind::ApiKey,
            label: None,
            plan: None,
        })),
        Step::Update(AgentUpdate::Usage(Usage {
            used_tokens: Some(40_000),
            context_size: Some(200_000),
            cost: Some(Cost {
                amount: 0.42,
                currency: "USD".into(),
            }),
            ..Default::default()
        })),
        chunk("Done"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Go");
    ui.wait_for("the charge", |ui| ui.shows("chat-cost"));
    ui.frame(|window, _| {
        let composer = window.find("chat-composer").bounds();
        let summary = window.find("chat-summary").bounds();
        let usage = window.find("chat-usage").bounds();
        let cost = window.find("chat-cost").bounds();
        assert!(composer.contains(&usage.origin) && composer.contains(&cost.origin));
        assert!(usage.top() >= composer.top() && usage.bottom() <= composer.bottom());
        assert!(usage.top() >= summary.bottom(), "not in the summary row");
        assert!(
            cost.left() >= usage.left() && cost.right() <= usage.right(),
            "the charge is beside the meter: {cost:?} in {usage:?}"
        );
        assert!(window.find("chat-summary").bounds().size.height > px(0.));
    });
}

#[test]
fn escape_and_stop_cancel_the_running_turn() {
    let never = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([chunk("Working on it"), Step::Wait(never.clone())])
        .turn([chunk("Again"), Step::Wait(never.clone())]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();

    ui.send(&chat, "Start");
    ui.wait_for("the turn", |ui| ui.agent_text(&chat) == "Working on it");
    ui.press("escape");
    ui.wait_for("the cancel", |ui| !running(ui, &chat));
    assert!(fixture.provider.calls().contains(&Call::Cancel));
    assert!(ui.entries(&chat).iter().any(|e| matches!(
        e,
        Entry::Notice {
            kind: NoticeKind::Stopped,
            ..
        }
    )));

    ui.send(&chat, "Once more");
    ui.wait_for("the second turn", |ui| {
        ui.agent_text(&chat).ends_with("Again")
    });
    ui.frame(|window, cx| window.click("chat-stop", cx));
    ui.wait_for("the second cancel", |ui| !running(ui, &chat));
}

#[test]
fn a_restarted_ui_replays_the_transcript_and_follows_the_stream() {
    let next = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([
            chunk("First answer"),
            Step::Update(AgentUpdate::AuthStatus(AuthStatus {
                kind: AuthKind::Account,
                label: None,
                plan: Some("Claude Max".into()),
            })),
            Step::Stop(StopReason::EndTurn),
        ])
        .turn([
            chunk("Second"),
            Step::Wait(next.clone()),
            chunk(" answer"),
            Step::Stop(StopReason::EndTurn),
        ]);
    let fixture = Fixture::new(provider);
    let store = MemoryLayoutStore::default();
    let mut first = open_ui(&fixture, store.clone());
    let chat = first.new_chat();
    first.send(&chat, "One");
    first.wait_for("the first answer", |ui| {
        ui.agent_text(&chat) == "First answer" && !running(ui, &chat)
    });
    // Where usage is billed is in the agent chip's tooltip.
    let tip = first.cx.read(|cx| chat.read(cx).agent_tip());
    assert!(tip.ends_with(" · Billing: Claude Max"), "{tip}");
    let before = first.entries(&chat);
    first
        .shell
        .update(&mut first.cx, |shell, cx| shell.save_now(cx));
    let session = first.cx.read(|cx| chat.read(cx).session().clone());
    // Layouts are kept per workspace.
    let workspace = first.cx.read(|cx| {
        Workspaces::global(cx)
            .unwrap()
            .read(cx)
            .current()
            .unwrap()
            .id
            .clone()
    });
    drop(first);
    assert!(store.load(&workspace.0).unwrap().is_some());

    // A new UI process: the layout brings the tab back, and it replays.
    let mut second = open_ui(&fixture, store);
    let chat = second.chat();
    assert_eq!(
        second.cx.read(|cx| chat.read(cx).session().clone()),
        session
    );
    second.wait_for("the replayed transcript", |ui| ui.entries(&chat) == before);

    second.send(&chat, "Two");
    second.wait_for("the live stream", |ui| {
        ui.agent_text(&chat) == "First answer|Second"
    });
    next.notify_one();
    second.wait_for("the end of the turn", |ui| {
        ui.agent_text(&chat) == "First answer|Second answer" && !running(ui, &chat)
    });
}

/// The connection's daemon ends every live subscription to `topic` with an
/// error, as when this client lags; returns how many.
fn break_subscriptions(ui: &mut Ui, topic: &str) -> usize {
    ui.cx.read(|cx| {
        crate::daemon::Daemon::global(cx)
            .unwrap()
            .read(cx)
            .break_subscriptions(topic)
    })
}

/// #879: a chat's updates that end with an error while the connection
/// stays up are taken again from the last one applied, by the same path as
/// every other daemon view (`Resumable`): the chat keeps streaming, nothing
/// repeats, no error shows and no fresh snapshot is needed.
#[test]
fn a_chat_whose_updates_break_resubscribes_and_keeps_streaming() {
    use crate::resume::RESUBSCRIBE_DELAY;
    use coqo_protocol::{Topic as _, methods::agents::Updates};
    let next = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn([
        chunk("Hello"),
        Step::Wait(next.clone()),
        chunk(", world"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Say hello");
    ui.wait_for("the first chunk", |ui| ui.agent_text(&chat) == "Hello");

    assert_eq!(break_subscriptions(&mut ui, Updates::NAME), 1);
    next.notify_one();
    ui.wait_for("the rest of the reply", |ui| {
        // The resubscribe waits a moment (the test clock is simulated).
        ui.cx.executor().advance_clock(RESUBSCRIBE_DELAY);
        ui.agent_text(&chat) == "Hello, world" && !running(ui, &chat)
    });
    assert!(!ui.shows("chat-error"), "no error shows");
    let users = ui
        .entries(&chat)
        .iter()
        .filter(|e| matches!(e, Entry::User { .. }))
        .count();
    assert_eq!(users, 1, "nothing was applied twice");
    let snapshots = ui
        .cx
        .read(|cx| chat.read(cx).feed().unwrap().read(cx).snapshots());
    assert_eq!(snapshots, 1, "resumed, not started over");
}

/// #879: the CHATS list shows the app's one follow of `sessions/changes`
/// (the agent activity's), so when that subscription ends with an error on
/// a live connection, it is taken again and the list keeps up.
#[test]
fn the_chat_list_keeps_up_after_its_changes_break() {
    use crate::resume::RESUBSCRIBE_DELAY;
    use coqo_protocol::{Topic as _, methods::agents::Changes};
    let provider = ScriptedProvider::new().turn([chunk("Hi"), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    assert_eq!(
        break_subscriptions(&mut ui, Changes::NAME),
        1,
        "one follow of the sessions' changes"
    );
    ui.send(&chat, "Hello");
    ui.wait_for("the done dot", |ui| {
        ui.cx.executor().advance_clock(RESUBSCRIBE_DELAY);
        ui.listed()[0].state == AgentState::Done
    });
}

/// The CHATS list's error once a new chat fails with `provider`.
fn new_chat_error(provider: ScriptedProvider) -> String {
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    ui.press(if cfg!(target_os = "macos") {
        "cmd-shift-n"
    } else {
        "ctrl-shift-n"
    });
    ui.wait_for("the sign-in guidance", |ui| {
        ui.cx.read(|cx| {
            ChatList::global(cx)
                .unwrap()
                .read(cx)
                .error()
                .is_some_and(|e| e.contains("needs you to sign in"))
        })
    });
    assert!(ui.chats().is_empty());
    ui.frame(|window, _| assert!(window.try_find("chat-list-error").is_some()));
    ui.cx.read(|cx| {
        ChatList::global(cx)
            .unwrap()
            .read(cx)
            .error()
            .unwrap()
            .to_owned()
    })
}

#[test]
fn a_provider_that_needs_a_login_says_how_to_sign_in() {
    let provider = ScriptedProvider::new()
        .status(ProviderStatus {
            sign_in: Some(sign_in_action()),
            ..ProviderStatus::ready()
        })
        .fail_start(ProviderError::AuthRequired("signed out".into()));
    let error = new_chat_error(provider);
    // The provider's own words say how (#604): the chat has none of its own.
    assert!(
        error.contains("Run `claude` in a terminal and use `/login` there."),
        "{error}"
    );
}

#[test]
fn any_agent_that_needs_a_login_gets_neutral_sign_in_help() {
    // An ACP agent that says nothing about its sign-in (#604).
    let provider =
        ScriptedProvider::new().fail_start(ProviderError::AuthRequired("signed out".into()));
    let error = new_chat_error(provider);
    assert!(
        error.contains("Sign in to the agent in its own tool."),
        "{error}"
    );
    assert!(
        !error.to_lowercase().contains("claude"),
        "no Claude wording for another agent: {error}"
    );
}

fn sign_in_action() -> ProviderAction {
    ProviderAction {
        id: "sign-in".into(),
        label: "Open `claude` in a terminal".into(),
        description: Some("Run `claude` in a terminal and use `/login` there.".into()),
        run: ProviderActionRun::Terminal {
            program: "/usr/local/bin/claude".into(),
            args: vec![],
        },
    }
}

#[test]
fn a_provider_that_isnt_set_up_offers_its_setup_and_starts_after_it() {
    let provider = ScriptedProvider::new()
        .status(ProviderStatus {
            ready: false,
            message: Some("Claude Code chats need the Claude ACP adapter".into()),
            actions: vec![ProviderAction {
                id: "install-adapter".into(),
                label: "Install Claude ACP adapter (npm)".into(),
                description: None,
                run: ProviderActionRun::Daemon,
            }],
            sign_in: Some(sign_in_action()),
        })
        .action(
            "install-adapter",
            Some(ProviderStatus {
                sign_in: Some(sign_in_action()),
                ..ProviderStatus::ready()
            }),
        );
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    ui.press(if cfg!(target_os = "macos") {
        "cmd-shift-n"
    } else {
        "ctrl-shift-n"
    });
    ui.wait_for("the setup message", |ui| {
        ui.shows("chat-action-install-adapter")
    });
    let error = ui.cx.read(|cx| {
        ChatList::global(cx)
            .unwrap()
            .read(cx)
            .error()
            .map(str::to_owned)
    });
    assert_eq!(
        error.as_deref(),
        Some("Claude Code chats need the Claude ACP adapter")
    );
    assert!(ui.chats().is_empty());
    // Nothing runs until the button is pressed.
    assert!(fixture.provider.calls().is_empty());

    ui.frame(|window, cx| window.click(name("chat-action-install-adapter"), cx));
    let chat = ui.chat();
    assert_eq!(
        fixture.provider.calls()[0],
        Call::RunAction(coqo_agents::ActionRequest::new("install-adapter"))
    );
    ui.wait_for("the chat in the sidebar", |ui| ui.listed().len() == 1);
    assert!(!ui.shows("chat-action-install-adapter"));
    ui.send(&chat, "hi");
    ui.wait_for("the reply", |ui| ui.agent_text(&chat) == "ok");
}

#[test]
fn signing_in_opens_the_agents_own_tool_in_a_terminal() {
    let provider = ScriptedProvider::new()
        .status(ProviderStatus {
            sign_in: Some(sign_in_action()),
            ..ProviderStatus::ready()
        })
        .fail_start(ProviderError::AuthRequired("signed out".into()));
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    ui.press(if cfg!(target_os = "macos") {
        "cmd-shift-n"
    } else {
        "ctrl-shift-n"
    });
    ui.wait_for("the sign-in button", |ui| ui.shows("chat-action-sign-in"));
    let actions = ui
        .cx
        .read(|cx| ChatList::global(cx).unwrap().read(cx).actions().to_vec());
    assert_eq!(actions, [("fake".to_owned(), sign_in_action())]);
}

// ---- composer (#64) -----------------------------------------------------------

/// Every prompt the agent received, in order.
fn prompts(provider: &ScriptedProvider) -> Vec<Vec<ContentBlock>> {
    provider
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Prompt(content) => Some(content),
            _ => None,
        })
        .collect()
}

fn no_embedding() -> ProviderCapabilities {
    ProviderCapabilities {
        resume: true,
        modes: true,
        images: false,
        embedded_context: false,
        terminal: false,
        terminal_start: false,
    }
}

#[test]
fn an_at_mention_is_sent_as_a_resource_link() {
    let fixture = Fixture::new(ScriptedProvider::new().capabilities(no_embedding()));
    std::fs::write(fixture.project.join("src/lib.rs"), "pub fn lib() {}\n").unwrap();
    std::fs::create_dir_all(fixture.project.join("target")).unwrap();
    std::fs::write(fixture.project.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(fixture.project.join("target/main.o"), "").unwrap();
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();

    ui.type_text(&chat, "Look at @mai");
    ui.wait_for("the file matches", |ui| ui.shows("chat-mention-option-0"));
    // Only src/main.rs matches: target/ is ignored.
    assert!(!ui.shows("chat-mention-option-1"));
    // Arrow keys wrap around the one match; Enter picks it.
    ui.press("down");
    ui.press("up");
    ui.press("enter");
    assert_eq!(ui.composer_text(&chat), "Look at @src/main.rs ");
    assert!(!ui.shows("chat-completion"), "the popover closed");
    let composer = ui.cx.read(|cx| chat.read(cx).composer().clone());
    let mentions = ui.cx.read(|cx| composer.read(cx).mentions(cx));
    assert_eq!(mentions.len(), 1, "the mention is a chip");

    ui.type_text(&chat, "please");
    ui.press("enter");
    ui.wait_for("the prompt", |_| !prompts(&fixture.provider).is_empty());
    let main = fixture.path("src/main.rs");
    assert_eq!(
        prompts(&fixture.provider)[0],
        [
            ContentBlock::text("Look at @src/main.rs please"),
            ContentBlock::ResourceLink {
                uri: format!("file://{main}"),
                name: "main.rs".into(),
                mime_type: None,
                size: Some(13),
            },
        ]
    );
    // The transcript shows the mention as a chip on the prompt.
    ui.wait_for("the prompt in the transcript", |ui| {
        ui.entries(&chat)
            .iter()
            .any(|e| matches!(e, Entry::User { content } if content.len() == 2))
    });
}

#[test]
fn a_small_mentioned_file_is_embedded_when_the_provider_takes_context() {
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.type_text(&chat, "@main");
    ui.wait_for("the file matches", |ui| ui.shows("chat-mention-option-0"));
    ui.press("tab");
    ui.press("enter");
    ui.wait_for("the prompt", |_| !prompts(&fixture.provider).is_empty());
    assert_eq!(
        prompts(&fixture.provider)[0],
        [
            ContentBlock::text("@src/main.rs"),
            ContentBlock::Resource {
                uri: format!("file://{}", fixture.path("src/main.rs")),
                mime_type: None,
                text: "fn main() {}\n".into(),
            },
        ]
    );
}

#[test]
fn slash_commands_complete_from_the_sessions_commands() {
    let command = |name: &str, description: &str| AvailableCommand {
        name: name.into(),
        description: description.into(),
        input_hint: None,
    };
    let provider = ScriptedProvider::new().on_start([
        AgentUpdate::Modes(test_modes()),
        AgentUpdate::AvailableCommands(vec![
            command("compact", "Summarise the conversation"),
            command("review", "Review a pull request"),
            command("release-notes", "A skill: draft release notes"),
        ]),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.wait_for("the commands", |ui| {
        ui.cx
            .read(|cx| chat.read(cx).transcript().commands.len() == 3)
    });

    // Esc closes the popover without stopping anything.
    ui.type_text(&chat, "/");
    ui.wait_for("the command list", |ui| ui.shows("chat-command-option-2"));
    ui.press("escape");
    assert!(!ui.shows("chat-completion"));
    assert!(!fixture.provider.calls().contains(&Call::Cancel));
    // It stays closed for this word: typing on doesn't reopen it.
    ui.type_text(&chat, "x");
    assert!(!ui.shows("chat-completion"));

    // A new `/` word opens it again.
    ui.press("backspace");
    ui.press("backspace");
    ui.type_text(&chat, "/re");
    ui.wait_for("the filtered list", |ui| {
        ui.shows("chat-command-option-1") && !ui.shows("chat-command-option-2")
    });
    // `review` and `release-notes` both start with "re", the shorter first.
    ui.press("down");
    ui.press("up");
    ui.press("tab");
    assert_eq!(ui.composer_text(&chat), "/review ");
    ui.type_text(&chat, "#42");
    ui.press("enter");
    ui.wait_for("the prompt", |_| !prompts(&fixture.provider).is_empty());
    assert_eq!(
        prompts(&fixture.provider)[0],
        [ContentBlock::text("/review #42")]
    );
}

#[test]
fn the_provider_dropdown_starts_the_chat_on_the_chosen_provider() {
    let other = ScriptedProvider::new().turn([
        chunk("From the other agent"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::with_other(ScriptedProvider::new(), Some(&other));
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    let first = ui.cx.read(|cx| chat.read(cx).session().clone());
    assert_eq!(ui.listed()[0].provider, "fake");
    ui.wait_for("the providers", |ui| {
        ui.cx.read(|cx| chat.read(cx).providers().len() == 2)
    });

    ui.frame(|window, cx| window.click("chat-provider", cx));
    assert!(ui.shows("chat-menu"));
    ui.frame(|window, cx| window.click(name("chat-provider-option-other"), cx));
    ui.wait_for("the new session", |ui| {
        let session = ui.cx.read(|cx| chat.read(cx).session().clone());
        session != first
            && ui
                .listed()
                .iter()
                .any(|s| s.id == session && s.provider == "other")
    });
    ui.wait_for("the empty session to close", |ui| {
        ui.listed().len() == 1 && fixture.provider.calls().contains(&Call::Close)
    });
    assert!(!ui.shows("chat-menu"));

    ui.send(&chat, "Hello");
    ui.wait_for("the other agent's answer", |ui| {
        ui.agent_text(&chat) == "From the other agent"
    });
    assert_eq!(prompts(&other), [vec![ContentBlock::text("Hello")]]);
    assert!(prompts(&fixture.provider).is_empty());
    // After the first prompt the provider is fixed.
    ui.frame(|window, cx| window.click("chat-provider", cx));
    assert!(!ui.shows("chat-menu"));
}

fn install_action() -> ProviderAction {
    ProviderAction {
        id: "install-adapter".into(),
        label: "Install the adapter".into(),
        description: None,
        run: ProviderActionRun::Daemon,
    }
}

#[test]
fn the_provider_dropdown_lists_an_agent_that_isnt_set_up_with_its_setup() {
    let other = ScriptedProvider::new()
        .status(ProviderStatus {
            ready: false,
            message: Some("The other agent needs its adapter".into()),
            actions: vec![install_action()],
            sign_in: None,
        })
        .action("install-adapter", Some(ProviderStatus::ready()));
    let fixture = Fixture::with_other(ScriptedProvider::new(), Some(&other));
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.wait_for("the providers", |ui| {
        ui.cx.read(|cx| chat.read(cx).providers().len() == 2)
    });

    ui.frame(|window, cx| window.click("chat-provider", cx));
    assert!(ui.shows("chat-menu"));
    // Its row can't be picked, and says why.
    // (On its name: its setup button shares the line.)
    ui.frame(|window, cx| {
        window.click_at(
            name("chat-provider-option-other"),
            Point::new(px(30.), px(13.)),
            cx,
        )
    });
    assert!(ui.shows("chat-menu"));
    assert!(ui.shows("chat-provider-action-other-install-adapter"));
    assert!(other.calls().is_empty());

    ui.frame(|window, cx| window.click(name("chat-provider-action-other-install-adapter"), cx));
    ui.wait_for("the adapter install", |_| {
        other
            .calls()
            .contains(&Call::RunAction(coqo_agents::ActionRequest::new(
                "install-adapter",
            )))
    });
    ui.wait_for("the provider ready", |ui| {
        ui.cx
            .read(|cx| chat.read(cx).providers().iter().all(|p| p.available))
    });
    assert!(!ui.shows("chat-provider-action-other-install-adapter"));
    let first = ui.cx.read(|cx| chat.read(cx).session().clone());
    ui.frame(|window, cx| window.click(name("chat-provider-option-other"), cx));
    ui.wait_for("the new session", |ui| {
        ui.cx.read(|cx| chat.read(cx).session().clone()) != first
    });
}

#[test]
fn a_switch_that_needs_a_login_offers_the_sign_in_terminal() {
    let other = ScriptedProvider::new()
        .status(ProviderStatus {
            sign_in: Some(sign_in_action()),
            ..ProviderStatus::ready()
        })
        .fail_start(ProviderError::AuthRequired("signed out".into()));
    let fixture = Fixture::with_other(ScriptedProvider::new(), Some(&other));
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.wait_for("the providers", |ui| {
        ui.cx.read(|cx| chat.read(cx).providers().len() == 2)
    });
    ui.frame(|window, cx| window.click("chat-provider", cx));
    ui.frame(|window, cx| window.click(name("chat-provider-option-other"), cx));
    ui.wait_for("the sign-in button", |ui| ui.shows("chat-error-sign-in"));
    let spawned = Rc::new(RefCell::new(Vec::new()));
    ui.cx.update(|cx| {
        crate::terminal::init(
            Rc::new(SpawnRecorder {
                spawned: spawned.clone(),
            }),
            cx,
        )
    });
    ui.frame(|window, cx| window.click("chat-error-sign-in", cx));
    ui.frame(|_, _| {});
    let spawned = spawned.borrow();
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].program.as_deref(), Some("/usr/local/bin/claude"));
}

/// A terminal backend that only records what is started.
struct SpawnRecorder {
    spawned: Rc<RefCell<Vec<SpawnParams>>>,
}

impl crate::terminal::TerminalBackend for SpawnRecorder {
    fn spawn(
        &self,
        params: SpawnParams,
    ) -> futures::channel::oneshot::Receiver<Result<TerminalInfo, String>> {
        self.spawned.borrow_mut().push(params);
        futures::channel::oneshot::channel().1
    }
    fn attach(&self, _: TerminalId) -> futures::channel::mpsc::UnboundedReceiver<TerminalUpdate> {
        futures::channel::mpsc::unbounded().1
    }
    fn input(&self, _: TerminalId, _: String) {}
    fn resize(&self, _: TerminalId, _: TermSize) {}
    fn scroll(&self, _: TerminalId, _: ScrollTo) {}
    fn close(&self, _: TerminalId) {}
}

#[test]
fn with_one_provider_the_chip_is_a_label() {
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.wait_for("the providers", |ui| {
        ui.cx.read(|cx| chat.read(cx).providers().len() == 1)
    });
    ui.frame(|window, cx| window.click("chat-provider", cx));
    assert!(!ui.shows("chat-menu"));
}

/// Whether the session's modes have reached `chat`. The session button
/// shows before they do; its mode row only after.
fn has_modes(ui: &mut Ui, chat: &Entity<ChatTab>) -> bool {
    ui.cx.read(|cx| chat.read(cx).transcript().modes.is_some())
}

#[test]
fn the_mode_dropdown_switches_the_mode() {
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.wait_for("the modes", |ui| has_modes(ui, &chat));
    ui.frame(|window, cx| window.click("chat-session", cx));
    // The menu has a row for the mode; its values are behind it.
    assert!(ui.shows("chat-menu-item-mode"));
    assert!(!ui.shows("chat-mode-option-default"));
    ui.frame(|window, cx| window.click("chat-menu-item-mode", cx));
    assert!(ui.shows("chat-mode-option-default"));
    // A second click on the button closes it again.
    ui.frame(|window, cx| window.click("chat-session", cx));
    assert!(!ui.shows("chat-menu"));
    ui.frame(|window, cx| window.click("chat-session", cx));
    ui.frame(|window, cx| window.click("chat-menu-item-mode", cx));
    ui.frame(|window, cx| window.click(name("chat-mode-option-plan"), cx));
    ui.wait_for("setMode", |ui| {
        fixture
            .provider
            .calls()
            .contains(&Call::SetMode("plan".into()))
            && ui.cx.read(|cx| {
                chat.read(cx)
                    .transcript()
                    .modes
                    .as_ref()
                    .is_some_and(|m| m.current_mode_id == "plan")
            })
    });
    assert!(!ui.shows("chat-menu"));
    // The keyboard works in the menu too: Enter opens the submenu on the
    // current mode (Plan); Up to Manual, Enter.
    ui.frame(|window, cx| window.click("chat-session", cx));
    ui.press("enter");
    assert!(ui.shows("chat-mode-option-default"));
    ui.press("up");
    ui.press("enter");
    ui.wait_for("setMode default", |_| {
        fixture
            .provider
            .calls()
            .contains(&Call::SetMode("default".into()))
    });
}

#[test]
fn the_chat_menus_fit_a_small_window_and_keep_the_wheel() {
    let provider = ScriptedProvider::new().on_start([
        AgentUpdate::Modes(test_modes()),
        AgentUpdate::ConfigOptions(test_config_options()),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let _chat = ui.new_chat();
    ui.wait_for("the model chip", |ui| ui.shows("chat-config"));
    ui.frame(|window, _| window.resize(size(px(800.), px(500.))));
    ui.frame(|window, cx| window.click("chat-config", cx));
    ui.frame(|window, cx| window.click("chat-menu-item-model", cx));
    ui.frame(|window, _| {
        let view = window.viewport_size();
        for id in ["chat-menu", "chat-submenu"] {
            let card = window.find(id).bounds();
            assert!(card.top() >= px(0.), "{id}: {card:?}");
            assert!(card.bottom() <= view.height, "{id}: {card:?}");
            assert!(card.right() <= view.width, "{id}: {card:?}");
        }
    });
    // The wheel over the open menu is the menu's, not the chat's.
    ui.frame(|window, cx| {
        window.scroll(
            "chat-menu",
            coqo_ui::gpui::ScrollDelta::Pixels(coqo_ui::gpui::point(px(0.), px(-400.))),
            cx,
        )
    });
    assert!(ui.shows("chat-menu"), "scrolling does not close the menu");
}

/// The bounds of every drawn element with one of `ids`, top to bottom.
fn drawn(ui: &mut Ui, ids: &[String]) -> Vec<(String, Bounds<coqo_ui::gpui::Pixels>)> {
    ui.frame(|window, _| {
        ids.iter()
            .filter_map(|id| window.try_find(name(id)).map(|e| (id.clone(), e.bounds())))
            .collect()
    })
}

#[test]
fn a_long_menu_keeps_one_line_rows_that_never_squeeze() {
    use coqo_agents::model::{ConfigOptionKind, ConfigOptionValue};
    // A model option with far more values than fit, each with a long
    // description: the rows used to be name over detail and shrank into
    // each other once the list overflowed (#1212).
    const MANY: usize = 40;
    let detail = "A long description of what this model is good at, how fast it \
        is and what it costs, far wider than the menu";
    let mut options = test_config_options();
    options[0].kind = ConfigOptionKind::Select {
        current_value: "m0".into(),
        options: (0..MANY)
            .map(|i| ConfigOptionValue {
                value: format!("m{i}"),
                name: format!("Model {i}"),
                description: Some(detail.into()),
                group: None,
            })
            .collect(),
    };
    let provider = ScriptedProvider::new().on_start([
        AgentUpdate::Modes(test_modes()),
        AgentUpdate::ConfigOptions(options),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let _chat = ui.new_chat();
    ui.wait_for("the model chip", |ui| ui.shows("chat-config"));
    ui.frame(|window, _| window.resize(size(px(900.), px(560.))));
    ui.frame(|window, cx| window.click("chat-config", cx));
    ui.frame(|window, cx| window.click("chat-menu-item-model", cx));
    assert!(ui.shows("chat-submenu"));
    let row_h = ui
        .cx
        .read(|cx| coqo_ui::ActiveTokens::tokens(cx).metrics.menu_row_height);
    let ids: Vec<String> = (0..MANY)
        .map(|i| format!("chat-config-option-model-m{i}"))
        .collect();
    let rows = drawn(&mut ui, &ids);
    assert!(rows.len() > 8, "the menu draws its rows: {}", rows.len());
    for (id, b) in &rows {
        assert_eq!(b.size.height, row_h, "{id} is one 26 px line: {b:?}");
    }
    for pair in rows.windows(2) {
        assert!(
            pair[1].1.top() >= pair[0].1.bottom(),
            "{} starts under {}",
            pair[1].0,
            pair[0].0
        );
    }
    // The description is still there: on the row's line, and whole in its
    // tooltip.
    ui.frame(|window, cx| window.hover(name(&ids[0]), cx));
    ui.cx.executor().advance_clock(Duration::from_secs(1));
    ui.cx.run_until_parked();
    ui.frame(|window, _| {
        let tip = window.find("tooltip").label().map(str::to_owned);
        assert!(
            tip.as_deref().is_some_and(|t| t.contains(detail)),
            "{tip:?}"
        );
    });
    // The menu's own rows are 26 px too.
    let items = drawn(
        &mut ui,
        &[
            "chat-menu-item-model".into(),
            "chat-menu-item-effort".into(),
        ],
    );
    assert_eq!(items.len(), 2);
    for (id, b) in &items {
        assert_eq!(b.size.height, row_h, "{id}: {b:?}");
    }
}

/// The current value's name of the chat's config option `id`.
fn option_value(ui: &mut Ui, chat: &Entity<ChatTab>, id: &str) -> Option<String> {
    ui.cx.read(|cx| {
        chat.read(cx)
            .transcript()
            .config_options
            .iter()
            .find(|o| o.id == id)
            .map(SessionConfigOption::value_name)
    })
}

/// The label of the model chip (`None` while the chat shows none).
fn model_chip(ui: &mut Ui) -> Option<String> {
    let chat = ui.chat();
    ui.cx.read(|cx| chat.read(cx).model_chip_label())
}

#[test]
fn the_model_menu_picks_a_model_and_an_effort_and_the_session_menu_flips_fast_mode() {
    let provider = ScriptedProvider::new().on_start([
        AgentUpdate::Modes(test_modes()),
        AgentUpdate::ConfigOptions(test_config_options()),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.wait_for("the model chip", |ui| ui.shows("chat-config"));
    // One chip for the model and the effort, one button for the rest: no
    // chip per option, and the read-only model label is gone.
    assert_eq!(model_chip(&mut ui).as_deref(), Some("Opus · Medium"));
    for gone in [
        "chat-config-effort",
        "chat-config-fast",
        "chat-mode",
        "chat-model",
    ] {
        assert!(!ui.shows(gone), "{gone}");
    }
    // The model, by mouse: one row per option, each opening its values
    // beside it; picking closes the menu.
    ui.frame(|window, cx| window.click("chat-config", cx));
    assert!(ui.shows("chat-menu-item-model"));
    assert!(ui.shows("chat-menu-item-effort"));
    assert!(!ui.shows("chat-config-option-model-opus"));
    ui.frame(|window, cx| window.click("chat-menu-item-model", cx));
    assert!(ui.shows("chat-submenu"));
    assert!(ui.shows("chat-config-option-model-opus"));
    assert!(!ui.shows("chat-config-option-effort-low"));
    // Another row's submenu replaces it.
    ui.frame(|window, cx| window.click("chat-menu-item-effort", cx));
    assert!(ui.shows("chat-config-option-effort-low"));
    assert!(!ui.shows("chat-config-option-model-opus"));
    ui.frame(|window, cx| window.click("chat-menu-item-model", cx));
    ui.frame(|window, cx| window.click(name("chat-config-option-model-sonnet"), cx));
    ui.wait_for("the model", |ui| {
        fixture.provider.calls().contains(&Call::SetConfigOption(
            "model".into(),
            ConfigValue::Value("sonnet".into()),
        )) && option_value(ui, &chat, "model").as_deref() == Some("Sonnet")
    });
    assert!(!ui.shows("chat-menu"));
    assert_eq!(model_chip(&mut ui).as_deref(), Some("Sonnet · Medium"));

    // The effort, by keyboard: Down to the Effort row, Right opens it on
    // Medium; Left closes it, Right opens it again; Down to High, Enter.
    ui.frame(|window, cx| window.click("chat-config", cx));
    ui.press("down");
    ui.press("right");
    assert!(ui.shows("chat-config-option-effort-low"));
    ui.press("left");
    assert!(!ui.shows("chat-config-option-effort-low"));
    assert!(ui.shows("chat-menu"), "Left closes only the submenu");
    ui.press("right");
    ui.press("down");
    ui.press("enter");
    ui.wait_for("the effort", |ui| {
        fixture.provider.calls().contains(&Call::SetConfigOption(
            "effort".into(),
            ConfigValue::Value("high".into()),
        )) && option_value(ui, &chat, "effort").as_deref() == Some("High")
    });
    assert!(!ui.shows("chat-menu"));
    assert_eq!(model_chip(&mut ui).as_deref(), Some("Sonnet · High"));

    // Fast mode is a switch in the session menu, which stays open.
    ui.frame(|window, cx| window.click("chat-session", cx));
    assert!(ui.shows("chat-menu-item-mode") && ui.shows("chat-menu-item-skeleton"));
    ui.frame(|window, cx| window.click("chat-config-fast", cx));
    ui.wait_for("fast mode", |ui| {
        option_value(ui, &chat, "fast").as_deref() == Some("On")
    });
    assert!(fixture.provider.calls().contains(&Call::SetConfigOption(
        "fast".into(),
        ConfigValue::Boolean(true)
    )));
    assert!(ui.shows("chat-menu"));
    ui.frame(|window, cx| window.click("chat-config-fast", cx));
    ui.wait_for("fast mode off", |ui| {
        option_value(ui, &chat, "fast").as_deref() == Some("Off")
    });
    assert!(ui.shows("chat-menu"));

    // The agent changes one itself: the chip follows. The turn header shows
    // the model the turn ran with.
    let mut lowered = test_config_options();
    lowered[0].set_value(&ConfigValue::Value("sonnet".into()));
    lowered[1].set_value(&ConfigValue::Value("low".into()));
    fixture.provider.push_turn([
        Step::Update(AgentUpdate::ConfigOptions(lowered)),
        chunk("Lowered the effort"),
        Step::Stop(StopReason::EndTurn),
    ]);
    ui.send(&chat, "Go faster");
    ui.wait_for("the agent's change", |ui| {
        option_value(ui, &chat, "effort").as_deref() == Some("Low") && !running(ui, &chat)
    });
    assert_eq!(model_chip(&mut ui).as_deref(), Some("Sonnet · Low"));
    let header = ui
        .entries(&chat)
        .into_iter()
        .find_map(|e| match e {
            Entry::TurnStart { model, .. } => Some(model),
            _ => None,
        })
        .expect("a turn header");
    assert_eq!(header.as_deref(), Some("Sonnet"));
}

#[test]
fn the_menus_only_offer_what_the_session_advertises() {
    // A session with a model and nothing else.
    let provider = ScriptedProvider::new().on_start([AgentUpdate::ConfigOptions(
        test_config_options().into_iter().take(1).collect(),
    )]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let _chat = ui.new_chat();
    ui.wait_for("the model chip", |ui| ui.shows("chat-config"));
    assert_eq!(model_chip(&mut ui).as_deref(), Some("Opus"));
    ui.frame(|window, cx| window.click("chat-config", cx));
    assert!(ui.shows("chat-menu-item-model"));
    assert!(!ui.shows("chat-menu-item-effort"));
    ui.frame(|window, cx| window.click("chat-menu-item-model", cx));
    assert!(ui.shows("chat-config-option-model-sonnet"));
    assert!(!ui.shows("chat-config-option-effort-low"));
    ui.frame(|window, cx| window.click("chat-config", cx));
    // No fast mode and no session modes: just the skeleton choice.
    ui.frame(|window, cx| window.click("chat-session", cx));
    assert!(!ui.shows("chat-config-fast"));
    assert!(!ui.shows("chat-menu-item-mode"));
    assert!(ui.shows("chat-menu-item-skeleton"));
    ui.frame(|window, cx| window.click("chat-menu-item-skeleton", cx));
    assert!(ui.shows("chat-skeleton-option-auto"));

    // A session with no options at all has no model chip.
    let bare = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&bare, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    // Modes are all it reports at start: once they are in, so is anything
    // that could have made a model chip.
    ui.wait_for("the session's modes", |ui| has_modes(ui, &chat));
    assert!(ui.shows("chat-session"));
    assert!(!ui.shows("chat-config"));
}

#[test]
fn the_composer_row_fits_a_narrow_window() {
    use coqo_ui::gpui::{px, size};
    let provider = ScriptedProvider::new().on_start([
        AgentUpdate::Modes(test_modes()),
        AgentUpdate::ConfigOptions(test_config_options()),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let _chat = ui.new_chat();
    ui.wait_for("the model chip", |ui| ui.shows("chat-config"));
    for width in [1440., 900., 700.] {
        ui.frame(|window, _| window.resize(size(px(width), px(900.))));
        ui.cx.run_until_parked();
        let (composer, send, controls) = ui.frame(|window, _| {
            let composer = window.find("chat-composer").bounds();
            let send = window.find("chat-send").bounds();
            let controls: Vec<_> = ["chat-provider", "chat-config", "chat-session"]
                .map(|id| (id, window.find(id).bounds()))
                .into();
            (composer, send, controls)
        });
        for (id, b) in controls {
            assert!(
                b.left() >= composer.left() && b.right() <= composer.right(),
                "{id} leaves the composer at {width}: {b:?} in {composer:?}"
            );
            // The same line as Send: nothing wrapped under it.
            assert!(
                b.top() < send.bottom() && b.bottom() > send.top(),
                "{id} wrapped at {width}: {b:?}, send {send:?}"
            );
        }
        assert!(send.right() <= composer.right(), "send at {width}");
    }
}

#[test]
fn a_mode_config_option_replaces_the_mode_chip() {
    use coqo_agents::model::{ConfigOptionKind, ConfigOptionValue, config_category};

    let mut options = test_config_options();
    options.push(SessionConfigOption {
        id: "mode".into(),
        name: "Mode".into(),
        description: None,
        category: Some(config_category::MODE.into()),
        kind: ConfigOptionKind::Select {
            current_value: "default".into(),
            options: [("default", "Manual"), ("plan", "Plan")]
                .map(|(value, name)| ConfigOptionValue {
                    value: value.into(),
                    name: name.into(),
                    description: None,
                    group: None,
                })
                .to_vec(),
        },
    });
    let provider = ScriptedProvider::new().on_start([
        AgentUpdate::Modes(test_modes()),
        AgentUpdate::ConfigOptions(options),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.wait_for("the mode option", |ui| {
        ui.cx.read(|cx| {
            chat.read(cx)
                .transcript()
                .config_options
                .iter()
                .any(|o| o.id == "mode")
        })
    });
    ui.frame(|window, cx| window.click("chat-session", cx));
    assert!(!ui.shows("chat-mode-option-plan"));
    ui.frame(|window, cx| window.click("chat-menu-item-mode", cx));
    ui.frame(|window, cx| window.click(name("chat-config-option-mode-plan"), cx));
    ui.wait_for("the mode", |ui| {
        ui.cx.read(|cx| {
            chat.read(cx)
                .transcript()
                .modes
                .as_ref()
                .is_some_and(|m| m.current_mode_id == "plan")
        })
    });
    assert!(fixture.provider.calls().contains(&Call::SetConfigOption(
        "mode".into(),
        ConfigValue::Value("plan".into())
    )));
}

#[test]
fn up_in_an_empty_composer_recalls_earlier_prompts() {
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    for (n, text) in ["First", "Second"].into_iter().enumerate() {
        ui.send(&chat, text);
        ui.wait_for("the answer", |ui| {
            !running(ui, &chat)
                && ui
                    .entries(&chat)
                    .iter()
                    .filter(|e| matches!(e, Entry::User { .. }))
                    .count()
                    == n + 1
        });
    }
    ui.press("up");
    assert_eq!(ui.composer_text(&chat), "Second");
    ui.press("up");
    assert_eq!(ui.composer_text(&chat), "First");
    ui.press("up");
    assert_eq!(ui.composer_text(&chat), "First", "stays at the oldest");
    ui.press("down");
    assert_eq!(ui.composer_text(&chat), "Second");
    ui.press("down");
    assert_eq!(ui.composer_text(&chat), "");
}

#[test]
fn messages_sent_during_a_turn_queue_and_go_one_per_turn() {
    let gate = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([chunk("One"), Step::Wait(gate.clone())])
        .turn([chunk("Two"), Step::Wait(gate.clone())])
        .turn([chunk("Three")]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    let queued = |ui: &mut Ui| ui.cx.read(|cx| chat.read(cx).queued());

    ui.send(&chat, "Start");
    ui.wait_for("the turn", |ui| ui.agent_text(&chat) == "One");
    ui.send(&chat, "Second");
    ui.send(&chat, "Third");
    assert_eq!(queued(&mut ui), ["Second", "Third"]);
    assert_eq!(ui.composer_text(&chat), "");
    assert!(ui.shows("chat-queue"));
    // Each is drawn as a message, with a queue icon (#1145).
    ui.frame(|window, _| {
        for ix in 0..2usize {
            assert!(window.try_find(("chat-queued-bubble", ix)).is_some());
            assert!(window.try_find(("chat-queued-icon", ix)).is_some());
        }
    });

    // Up takes the last one back to edit; sending queues it in its place.
    ui.press("up");
    assert_eq!(ui.composer_text(&chat), "Third");
    assert_eq!(queued(&mut ui), ["Second"]);
    ui.send(&chat, "Third, edited");
    assert_eq!(queued(&mut ui), ["Second", "Third, edited"]);

    // The delete icon shows on hover and drops one.
    ui.send(&chat, "Never mind");
    ui.frame(|window, cx| window.hover(("chat-queued", 2usize), cx));
    ui.frame(|window, cx| window.click(("chat-queued-delete", 2usize), cx));
    assert_eq!(queued(&mut ui), ["Second", "Third, edited"]);

    // Each turn's end sends the next one.
    gate.notify_one();
    ui.wait_for("the second turn", |ui| ui.agent_text(&chat) == "One|Two");
    assert_eq!(queued(&mut ui), ["Third, edited"]);
    gate.notify_one();
    ui.wait_for("the third turn", |ui| {
        ui.agent_text(&chat) == "One|Two|Three" && !running(ui, &chat)
    });
    assert!(queued(&mut ui).is_empty());
    assert!(!ui.shows("chat-queue"));
    let sent: Vec<String> = prompts(&fixture.provider)
        .iter()
        .map(|content| match &content[0] {
            ContentBlock::Text { text } => text.clone(),
            other => panic!("not text: {other:?}"),
        })
        .collect();
    assert_eq!(sent, ["Start", "Second", "Third, edited"]);
}

/// Config options shaped like Claude's adapter, for screenshots.
fn screenshot_config_options() -> Vec<SessionConfigOption> {
    use coqo_agents::model::{ConfigOptionKind, ConfigOptionValue, config_category};

    let select =
        |id: &str, name: &str, category: &str, current: &str, values: &[(&str, &str, &str)]| {
            SessionConfigOption {
                id: id.into(),
                name: name.into(),
                description: None,
                category: Some(category.into()),
                kind: ConfigOptionKind::Select {
                    current_value: current.into(),
                    options: values
                        .iter()
                        .map(|(value, name, description)| ConfigOptionValue {
                            value: (*value).into(),
                            name: (*name).into(),
                            description: (!description.is_empty()).then(|| (*description).into()),
                            group: None,
                        })
                        .collect(),
                },
            }
        };
    vec![
        select(
            "model",
            "Model",
            config_category::MODEL,
            "opus",
            &[
                ("default", "Default (recommended)", "Opus for complex work"),
                ("opus", "Opus", "Most capable for complex work"),
                ("sonnet", "Sonnet", "Best for everyday tasks"),
                ("haiku", "Haiku", "Fastest for quick answers"),
                // As long as Claude's list: the card scrolls.
                ("claude-sonnet-5", "Sonnet 5", ""),
                ("claude-opus-5", "Opus 5", ""),
                ("claude-opus-4-8", "Opus 4.8", ""),
                ("claude-opus-4-7", "Opus 4.7", ""),
                ("claude-sonnet-4-6", "Sonnet 4.6", ""),
            ],
        ),
        select(
            "effort",
            "Effort",
            config_category::THOUGHT_LEVEL,
            "high",
            &[
                ("low", "Low", ""),
                ("medium", "Medium", ""),
                ("high", "High", ""),
                ("max", "Max", ""),
            ],
        ),
        SessionConfigOption {
            id: "fast_mode".into(),
            name: "Fast mode".into(),
            description: None,
            category: Some(config_category::SPEED.into()),
            kind: ConfigOptionKind::Boolean {
                current_value: true,
            },
        },
        select(
            "mode",
            "Mode",
            config_category::MODE,
            "default",
            &[
                ("default", "Manual", ""),
                ("acceptEdits", "Accept edits", ""),
                ("plan", "Plan", ""),
            ],
        ),
    ]
}

/// Renders a chat tab offscreen to PNGs for visual review against board 1.
/// Needs a GPU: `cargo test -p coqo -- --ignored chat_screenshots`.
/// Writes `coqo-chat-<appearance>.png`, `coqo-composer-<appearance>.png`
/// (an @-mention popover) and `coqo-settings-<appearance>.png` (config
/// option chips, the model dropdown open) to `$COQO_SHOT_DIR` (default: the
/// system temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn chat_screenshots() {
    use coqo_agents::model::{
        PermissionRequest, PermissionRequestId, PermissionRule, PermissionRuleId,
        PermissionRuleSpec, SessionId, SessionUpdate, Usage,
    };
    use coqo_ui::test::render_offscreen;

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let info = |id: &str, title: &str, state: AgentState, at: i64| SessionInfo {
        id: SessionId(id.into()),
        provider: "claude-acp".into(),
        workspace: Some("ws-shop".into()),
        cwd: "/work/shop".into(),
        title: Some(title.into()),
        state,
        state_reason: None,
        state_since: None,
        status: None,
        criteria: Vec::new(),
        tool_use: Vec::new(),
        worktrees: Vec::new(),
        editor_tools: Some(coqo_agents::model::EditorTools::Connected),
        editor_tools_reason: None,
        terminal: None,
        skeleton_mode: None,
        walkthrough_mode: None,
        mode: Some("default".into()),
        closed: false,
        created_at: at,
        updated_at: at,
        parent: None,
    };
    let with_status = |mut i: SessionInfo, text: &str, progress: Option<(u64, u64)>| {
        i.status = Some(coqo_agents::model::AgentStatus {
            text: text.into(),
            state: None,
            progress: progress.map(|(current, total)| StatusProgress { current, total }),
            turn: Some(1),
            updated_at: i.updated_at,
        });
        i
    };
    let shipping = move || {
        use coqo_agents::model::{
            AcceptanceCriterion, CriterionAuthor, CriterionEvidence, CriterionStatus,
        };
        let criterion =
            |id: &str, text: &str, status, evidence: Vec<CriterionEvidence>| AcceptanceCriterion {
                id: id.into(),
                text: text.into(),
                status,
                evidence,
                changed_by: CriterionAuthor::Agent,
                updated_at: 3,
            };
        let mut i = with_status(
            info(
                "s1",
                "Free shipping threshold",
                AgentState::NeedsPermission,
                3,
            ),
            "Writing tests for the threshold",
            Some((2, 4)),
        );
        i.criteria = vec![
            criterion(
                "AC1",
                "Orders of 50 EUR or more ship free",
                CriterionStatus::Met,
                vec![CriterionEvidence {
                    text: "test free_from_threshold passes".into(),
                    path: Some("/work/shop/src/shipping.rs".into()),
                    line: Some(7),
                }],
            ),
            criterion(
                "AC2",
                "Smaller orders keep the flat fee",
                CriterionStatus::Pending,
                vec![],
            ),
            criterion(
                "AC3",
                "Totals show the saving",
                CriterionStatus::Failed,
                vec![CriterionEvidence {
                    text: "Cart::totals drops the discount line".into(),
                    path: None,
                    line: None,
                }],
            ),
        ];
        i
    };
    let diff = |path: &str, old: Option<&str>, new: &str| ToolCallContent::Diff {
        path: format!("/work/shop/{path}"),
        old_text: old.map(str::to_owned),
        new_text: new.into(),
    };
    let tool = |id: &str, title: &str, kind, content: Vec<ToolCallContent>| {
        SessionUpdate::ToolCall(ToolCall {
            id: ToolCallId(id.into()),
            title: title.into(),
            name: None,
            kind,
            status: ToolCallStatus::Completed,
            content,
            locations: vec![],
            raw_input: None,
            raw_output: None,
            ..Default::default()
        })
    };
    let rule = |id: u64, tool, pattern: &str, decision| PermissionRule {
        id: PermissionRuleId(id),
        workspace: "ws-shop".into(),
        tool,
        pattern: pattern.into(),
        decision,
        created_at: 0,
    };
    let rules = vec![
        rule(1, ToolKind::Execute, "cargo test", RuleDecision::Allow),
        rule(2, ToolKind::Edit, "src/**", RuleDecision::Allow),
        rule(3, ToolKind::Execute, "cargo publish", RuleDecision::Reject),
    ];
    let step = |content: &str, status| PlanEntry {
        content: content.into(),
        priority: Default::default(),
        status,
    };
    let updates = vec![
        SessionUpdate::UserMessage {
            from: None,
            content: vec![ContentBlock::text(
                "Add a free-shipping threshold to the cart totals. Keep the rule in \
                 `ShippingPolicy` and cover it with tests.",
            )],
        },
        SessionUpdate::TurnStarted { turn: 1 },
        SessionUpdate::Usage(Usage {
            used_tokens: Some(48_200),
            context_size: Some(200_000),
            cost: None,
            model: Some("Opus".into()),
            meta: None,
        }),
        SessionUpdate::AuthStatus(AuthStatus {
            kind: AuthKind::Account,
            label: None,
            plan: Some("Claude plan".into()),
        }),
        SessionUpdate::Modes(test_modes()),
        SessionUpdate::AgentThoughtChunk {
            content: ContentBlock::text("The totals are computed in cart.rs."),
        },
        SessionUpdate::AgentMessageChunk {
            content: ContentBlock::text(
                "I added the threshold to **`ShippingPolicy`** and call it from \
                 `Cart::totals`. Orders at or above the threshold ship free, and the \
                 existing tests still pass.",
            ),
        },
        tool(
            "t1",
            "Edit src/shipping.rs",
            ToolKind::Edit,
            vec![diff(
                "src/shipping.rs",
                Some("pub struct ShippingPolicy {\n    pub flat: Money,\n}\n"),
                "pub struct ShippingPolicy {\n    pub flat: Money,\n    pub free_from: Money,\n}\n\nimpl ShippingPolicy {\n    pub fn fee(&self, subtotal: Money) -> Money {\n        if subtotal >= self.free_from { Money::ZERO } else { self.flat }\n    }\n}\n",
            )],
        ),
        tool(
            "t2",
            "Edit src/cart.rs",
            ToolKind::Edit,
            vec![diff(
                "src/cart.rs",
                Some("let shipping = policy.flat;\n"),
                "let shipping = policy.fee(subtotal);\n",
            )],
        ),
        tool("t3", "cargo test -p shop", ToolKind::Execute, vec![]),
        SessionUpdate::PermissionRequested(PermissionRequest {
            id: PermissionRequestId(1),
            title: "`cargo test -p shop`".into(),
            tool_call: Some(ToolCallUpdate {
                id: ToolCallId("t3".into()),
                raw_input: Some(coqo_ui::serde_json::json!({"command": "cargo test -p shop"})),
                ..ToolCallUpdate::default()
            }),
            options: ask().options,
            suggested_rule: None,
            questions: Vec::new(),
            detail: None,
        }),
        SessionUpdate::PermissionResolved {
            request_id: PermissionRequestId(1),
            outcome: PermissionOutcome::Selected {
                option_id: "allow-once".into(),
            },
            by_rule: Some(rules[0].clone()),
            remembered: None,
        },
        SessionUpdate::Walkthrough(Box::new({
            let mut w = walkthrough_summary("s1", "Free shipping threshold", "src/shipping.rs", 5);
            w.coverage = Some(incomplete_coverage("src/shipping.rs"));
            w
        })),
        SessionUpdate::Plan {
            entries: vec![
                step("Threshold in ShippingPolicy", PlanEntryStatus::Completed),
                step("Use it in Cart::totals", PlanEntryStatus::Completed),
                step("Tests for the threshold", PlanEntryStatus::InProgress),
                step("Update the changelog", PlanEntryStatus::Pending),
            ],
        },
        SessionUpdate::PermissionRequested(PermissionRequest {
            id: PermissionRequestId(2),
            title: "Write tests/shipping.rs".into(),
            tool_call: Some(ToolCallUpdate {
                id: ToolCallId("t4".into()),
                content: Some(vec![diff(
                    "tests/shipping.rs",
                    None,
                    "#[test]\nfn free_from_threshold() {\n    assert_eq!(policy().fee(eur(60)), Money::ZERO);\n}\n",
                )]),
                kind: Some(ToolKind::Edit),
                ..ToolCallUpdate::default()
            }),
            options: ask().options,
            suggested_rule: Some(PermissionRuleSpec {
                tool: ToolKind::Edit,
                pattern: "tests/**".into(),
            }),
            questions: Vec::new(),
            detail: None,
        }),
        SessionUpdate::State {
            state: AgentState::NeedsPermission,
            reason: None,
        },
    ];
    let shots = [
        ("chat-dark", Appearance::Dark, false),
        ("chat-light", Appearance::Light, false),
        ("composer-dark", Appearance::Dark, true),
        ("composer-light", Appearance::Light, true),
        ("setup-dark", Appearance::Dark, false),
        ("chat-model-menu-dark", Appearance::Dark, false),
        ("chat-model-menu-light", Appearance::Light, false),
        ("session-dark", Appearance::Dark, false),
        ("session-light", Appearance::Light, false),
        ("rename-tab-dark", Appearance::Dark, false),
        ("rename-row-light", Appearance::Light, false),
        ("ended-dark", Appearance::Dark, false),
        ("history-light", Appearance::Light, false),
        ("question-dark", Appearance::Dark, false),
        ("question-light", Appearance::Light, false),
        ("plan-dark", Appearance::Dark, false),
        ("plan-light", Appearance::Light, false),
        ("coverage-dark", Appearance::Dark, false),
        ("coverage-light", Appearance::Light, false),
    ];
    // A chat where the agent asks with its own tool (AskUserQuestion), or
    // asks to approve its plan (ExitPlanMode).
    let asking = |plan: bool| {
        let mut u = vec![
            SessionUpdate::UserMessage {
                from: None,
                content: vec![ContentBlock::text(
                    "Add a free-shipping threshold to the cart totals.",
                )],
            },
            SessionUpdate::TurnStarted { turn: 1 },
            SessionUpdate::AgentMessageChunk {
                content: ContentBlock::text(if plan {
                    "Here's how I'd do it."
                } else {
                    "Two things before I start."
                }),
            },
        ];
        if plan {
            u.push(SessionUpdate::PermissionRequested(PermissionRequest {
                id: PermissionRequestId(1),
                title: "Approve Plan".into(),
                tool_call: Some(ToolCallUpdate {
                    id: ToolCallId("plan-1".into()),
                    kind: Some(ToolKind::SwitchMode),
                    content: Some(vec![ToolCallContent::Content {
                        content: ContentBlock::text(
                            "## Free shipping threshold\n\n\
                             1. Add `free_from` to `ShippingPolicy` (default 50 EUR).\n\
                             2. Use `policy.fee(subtotal)` in `Cart::totals`.\n\
                             3. Show the saving as its own totals line.\n\
                             4. Tests: below, at and above the threshold.",
                        ),
                    }]),
                    ..ToolCallUpdate::default()
                }),
                options: vec![
                    PermissionOption {
                        id: "exit-plan-default".into(),
                        name: "Yes, manually approve edits".into(),
                        kind: PermissionOptionKind::AllowOnce,
                    },
                    PermissionOption {
                        id: "exit-plan-auto".into(),
                        name: "Yes, and auto-accept edits".into(),
                        kind: PermissionOptionKind::AllowAlways,
                    },
                    PermissionOption {
                        id: "reject".into(),
                        name: "No, keep planning".into(),
                        kind: PermissionOptionKind::RejectOnce,
                    },
                ],
                suggested_rule: None,
                questions: Vec::new(),
                detail: None,
            }));
            u.push(SessionUpdate::State {
                state: AgentState::NeedsPermission,
                reason: None,
            });
        } else {
            let mut threshold = agent_question(
                "question_0",
                "Where should the **free-shipping threshold** live?",
                AgentQuestionKind::Single,
                &[],
                true,
                false,
            );
            threshold.header = Some("Threshold".into());
            threshold.options = vec![
                QuestionChoice {
                    value: "Policy".into(),
                    label: "In `ShippingPolicy`".into(),
                    description: Some("One place for *every* shipping rule".into()),
                    preview: Some(
                        "pub struct ShippingPolicy {\n    pub flat: Money,\n    pub free_from: Money,\n}"
                            .into(),
                    ),
                },
                QuestionChoice {
                    value: "Config".into(),
                    label: "In the shop config".into(),
                    description: Some("Editable without a release".into()),
                    preview: None,
                },
            ];
            let mut tests = agent_question(
                "question_1",
                "Which cases should the tests cover?",
                AgentQuestionKind::Multi,
                &["Below the threshold", "Exactly at it", "Above it"],
                false,
                false,
            );
            tests.header = Some("Tests".into());
            u.push(SessionUpdate::PermissionRequested(PermissionRequest {
                id: PermissionRequestId(1),
                title: "Question".into(),
                tool_call: None,
                options: Vec::new(),
                suggested_rule: None,
                questions: vec![threshold, tests],
                detail: None,
            }));
            u.push(SessionUpdate::State {
                state: AgentState::NeedsInput,
                reason: Some(
                    "Waiting for your answer: Where should the free-shipping threshold live?"
                        .into(),
                ),
            });
        }
        u
    };
    // A short chat whose turn failed: with Retry, or, after a daemon
    // restart, ended because the agent lost its session.
    let short = |ended: bool| {
        let mut u = vec![
            SessionUpdate::UserMessage {
                from: None,
                content: vec![ContentBlock::text(
                    "Add a free-shipping threshold to the cart totals.",
                )],
            },
            SessionUpdate::TurnStarted { turn: 1 },
            SessionUpdate::AgentMessageChunk {
                content: ContentBlock::text(
                    "I'll keep the threshold in `ShippingPolicy` and use it in `Cart::totals`.",
                ),
            },
        ];
        if ended {
            u.push(SessionUpdate::TurnEnded {
                turn: 1,
                stop_reason: StopReason::Interrupted,
                error: Some("interrupted: the daemon stopped during the turn".into()),
            });
            u.push(SessionUpdate::Ended {
                reason: "Session not found".into(),
            });
            u.push(SessionUpdate::State {
                state: AgentState::Error,
                reason: Some("Can't resume: Session not found".into()),
            });
        } else {
            u.push(SessionUpdate::TurnEnded {
                turn: 1,
                stop_reason: StopReason::Error,
                error: Some("Overloaded: try again in a moment".into()),
            });
            u.push(SessionUpdate::State {
                state: AgentState::Error,
                reason: Some("Overloaded: try again in a moment".into()),
            });
        }
        u
    };
    for (name, appearance, composing) in shots {
        let setup = name.starts_with("setup");
        let mut updates = updates.clone();
        if !setup {
            // Claude's session config options: Model, Effort, Fast mode on,
            // Mode; the model dropdown open.
            updates.push(SessionUpdate::ConfigOptions {
                config_options: screenshot_config_options(),
            });
        }
        let settings = name.starts_with("chat-model-menu");
        let session_menu = name.starts_with("session");
        let coverage = name.starts_with("coverage");
        let (ended, history) = (name == "ended-dark", name == "history-light");
        if ended || history {
            updates = short(ended);
        }
        let (question, plan) = (name.starts_with("question"), name.starts_with("plan"));
        if question || plan {
            updates = asking(plan);
        }
        // The chat's info: the shipping chat, or for the short one, its
        // error.
        let s1 = move || {
            let mut i = shipping();
            if ended || history {
                i.state = AgentState::Error;
                i.state_reason = Some(if ended {
                    "Can't resume: Session not found".into()
                } else {
                    "Overloaded: try again in a moment".into()
                });
                i.status = None;
                i.criteria.clear();
            }
            if question || plan {
                i.state = if plan {
                    AgentState::NeedsPermission
                } else {
                    AgentState::NeedsInput
                };
                i.status = None;
                i.criteria.clear();
            }
            i
        };
        let renaming = match name {
            "rename-tab-dark" => Some(("s1", "Free shipping threshold", super::rename::Place::Tab)),
            "rename-row-light" => {
                Some(("s2", "Fix the flaky login test", super::rename::Place::Row))
            }
            _ => None,
        };
        let rules = rules.clone();
        let image = render_offscreen(appearance, size(1440., 900.), move |window, cx| {
            crate::workspace::init(None, cx);
            crate::shell::init(cx);
            if !setup {
                // The chat's workspace, a repository, so the header shows
                // Review diff (#1223).
                use coqo_protocol::methods::workspace::{
                    ProjectInfo, RootId, WorkspaceId, WorkspaceInfo, WorkspaceRoot,
                };
                let shop = WorkspaceInfo {
                    id: WorkspaceId("ws-shop".into()),
                    name: "shop".into(),
                    roots: vec![WorkspaceRoot {
                        id: RootId(0),
                        path: "/work/shop".into(),
                        name: "shop".into(),
                    }],
                    created_at: 1,
                    last_opened_at: 1,
                    open: true,
                    project: Some(ProjectInfo {
                        id: "/work/shop/.git".into(),
                        name: "shop".into(),
                        main_worktree: Some("/work/shop".into()),
                    }),
                    rail_position: None,
                    home: false,
                    color: None,
                    icon: None,
                };
                let known = crate::workspace::KnownWorkspaces::global(cx).unwrap();
                known.update(cx, |k, cx| k.set_for_tests(vec![shop], cx));
            }
            let list = ChatList::global(cx).unwrap();
            list.update(cx, |l, cx| {
                if setup {
                    // A first chat with Claude Code before its adapter is
                    // installed.
                    l.set_problem(
                        "Claude Code chats need the Claude ACP adapter: Coqo installs \
                         @agentclientprotocol/claude-agent-acp with npm into its data \
                         directory when you ask it to. It runs your own `claude` and your \
                         own login."
                            .into(),
                        "claude-acp".into(),
                        vec![ProviderAction {
                            id: "install-adapter".into(),
                            label: "Install Claude ACP adapter (npm)".into(),
                            description: None,
                            run: ProviderActionRun::Daemon,
                        }],
                        cx,
                    );
                    return;
                }
                l.set_preview_workspace("ws-shop");
                l.upsert(info("s3", "Bump the HTTP client", AgentState::Done, 1), cx);
                l.upsert(
                    with_status(
                        info("s2", "Fix the flaky login test", AgentState::Working, 2),
                        "Running the login tests",
                        Some((3, 8)),
                    ),
                    cx,
                );
                l.upsert(s1(), cx);
                if history {
                    for (id, title, at) in [
                        ("s4", "Upgrade to the 2024 edition", 0),
                        ("s5", "Why is checkout slow?", -1),
                    ] {
                        let mut i = info(id, title, AgentState::Done, at);
                        i.closed = true;
                        l.upsert(i, cx);
                    }
                    l.toggle_history(cx);
                }
            });
            let store = Rc::new(MemoryLayoutStore::default());
            let shell = cx.new(|cx| {
                let shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                if setup {
                    return shell;
                }
                let chat = cx.new(|cx| {
                    let mut chat = ChatTab::new(SessionId("s1".into()), window, cx);
                    chat.set_preview(s1(), "Claude Code", cx);
                    chat.apply((1..).zip(updates).collect(), cx);
                    chat.set_preview_rules(rules, cx);
                    if settings {
                        chat.set_preview_model_menu(cx);
                    }
                    if session_menu {
                        chat.set_preview_session_menu();
                    }
                    if coverage {
                        chat.set_preview_coverage_open();
                    }
                    if composing {
                        // An @-mention chip, and the popover for `@ship`.
                        chat.set_preview_files(
                            "/work/shop",
                            &[
                                "Cargo.toml",
                                "src/cart.rs",
                                "src/shipping.rs",
                                "src/ship_rates.rs",
                                "tests/shipping.rs",
                                "docs/shipping-policy.md",
                            ],
                        );
                        let text = "Compare @src/cart.rs with @ship";
                        let chip = coqo_ui::input::MentionSpan {
                            range: 8..20,
                            mention: coqo_ui::input::Mention {
                                id: "file:///work/shop/src/cart.rs".into(),
                                text: "@src/cart.rs".into(),
                                label: "@cart.rs".into(),
                            },
                        };
                        chat.composer()
                            .clone()
                            .update(cx, |c, cx| c.set_content(text, vec![chip], window, cx));
                    }
                    chat
                });
                shell.dock().update(cx, |dock, cx| {
                    dock.open_tab(coqo_ui::dock::AnyTab::new(chat), window, cx);
                });
                shell
            });
            if let Some((id, title, place)) = renaming {
                list.update(cx, |l, cx| {
                    l.start_rename(SessionId(id.into()), title.into(), place, None, window, cx)
                });
            }
            shell
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

/// Renders the live tool rows (#603): a finished command expanded as a
/// terminal block, a background dev server, a running subagent and a
/// running test command, as `coqo-tools-<appearance>.png` in
/// `$COQO_SHOT_DIR` (default: the system temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn tool_rows_screenshots() {
    use coqo_agents::model::{SessionId, SessionUpdate, ToolExit, ToolOutput, ToolOutputUpdate};
    use coqo_ui::test::render_offscreen;

    const NOW: i64 = 1_800_000_000_000;
    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let call = |id: &str, title: &str, kind, status, ago: i64| ToolCall {
        at: Some(NOW - ago),
        ..reported(id, title, kind, status)
    };
    let output = |text: &str, exit: Option<i32>| {
        Some(ToolOutput {
            text: text.into(),
            exit: exit.map(|code| ToolExit { code: Some(code) }),
        })
    };
    let under = |mut c: ToolCall| {
        c.parent = Some(ToolCallId("search".into()));
        SessionUpdate::ToolCall(c)
    };
    let updates = vec![
        SessionUpdate::UserMessage {
            from: None,
            content: vec![ContentBlock::text(
                "Run the shop tests, and find the TODOs left in the cart.",
            )],
        },
        SessionUpdate::TurnStarted { turn: 1 },
        SessionUpdate::AgentMessageChunk {
            content: ContentBlock::text(
                "I'll build first, keep the dev server up, and send a subagent after the TODOs \
                 while the tests run.",
            ),
        },
        SessionUpdate::ToolCall(ToolCall {
            output: output(
                "\u{1b}[1m\u{1b}[32m   Compiling\u{1b}[0m shop v0.4.0 (/work/shop)\n\
                 \u{1b}[1m\u{1b}[33mwarning\u{1b}[0m: unused import: `Money`\n \
                 \u{1b}[1m\u{1b}[34m-->\u{1b}[0m src/cart.rs:3:5\n\
                 \u{1b}[1m\u{1b}[32m    Finished\u{1b}[0m `dev` profile in 12.31s\n",
                None,
            ),
            ..call(
                "build",
                "cargo build -p shop",
                ToolKind::Execute,
                ToolCallStatus::InProgress,
                140_000,
            )
        }),
        SessionUpdate::ToolCallUpdate(ToolCallUpdate {
            id: ToolCallId("build".into()),
            status: Some(ToolCallStatus::Completed),
            output: Some(ToolOutputUpdate {
                exit: Some(ToolExit { code: Some(0) }),
                ..ToolOutputUpdate::default()
            }),
            at: Some(NOW - 127_000),
            ..ToolCallUpdate::default()
        }),
        SessionUpdate::ToolCall(ToolCall {
            output: output(
                "> shop@0.4.0 dev\n> vite\n\n  VITE v5.4.0  ready in 412 ms\n  \u{1b}[32m➜\u{1b}[0m  Local:   http://localhost:5173/\n",
                None,
            ),
            ..call(
                "dev",
                "npm run dev",
                ToolKind::Execute,
                ToolCallStatus::Completed,
                250_000,
            )
        }),
        SessionUpdate::ToolCall(call(
            "search",
            "Find the TODOs in the cart",
            ToolKind::Think,
            ToolCallStatus::InProgress,
            42_000,
        )),
        under(call(
            "s1",
            "grep -rn TODO src",
            ToolKind::Search,
            ToolCallStatus::Completed,
            40_000,
        )),
        under(call(
            "s2",
            "Read src/cart.rs",
            ToolKind::Read,
            ToolCallStatus::Completed,
            30_000,
        )),
        under(call(
            "s3",
            "Read src/shipping.rs",
            ToolKind::Read,
            ToolCallStatus::InProgress,
            4_000,
        )),
        SessionUpdate::ToolCall(ToolCall {
            output: output(
                "running 24 tests\ntest cart::totals ... \u{1b}[32mok\u{1b}[0m\ntest shipping::free_from_threshold ... \u{1b}[32mok\u{1b}[0m\ntest checkout::slow_path ... ",
                None,
            ),
            ..call(
                "test",
                "cargo test -p shop",
                ToolKind::Execute,
                ToolCallStatus::InProgress,
                75_000,
            )
        }),
        // A file read and a failure as the Claude adapter sends them: in a
        // fence, the file's lines numbered with tabs (#771).
        SessionUpdate::ToolCall(ToolCall {
            content: vec![ToolCallContent::Content {
                content: ContentBlock::text(
                    "```\n8\tuse crate::money::Money;\n9\t\n10\tpub struct Cart {\n11\t\titems: \
                     Vec<Item>,\n12\t}\n```",
                ),
            }],
            ..call(
                "read",
                "Read src/cart.rs (8 - 12)",
                ToolKind::Read,
                ToolCallStatus::Completed,
                20_000,
            )
        }),
        SessionUpdate::ToolCall(ToolCall {
            content: vec![ToolCallContent::Content {
                content: ContentBlock::text(
                    "```\n<tool_use_error>File does not exist.</tool_use_error>\n```",
                ),
            }],
            ..call(
                "missing",
                "Read src/coupon.rs",
                ToolKind::Read,
                ToolCallStatus::Failed,
                10_000,
            )
        }),
        // The agent is still at work: the composer's border breathes (#1144).
        SessionUpdate::State {
            state: AgentState::Working,
            reason: None,
        },
    ];
    for (name, appearance) in [
        ("tools-dark", Appearance::Dark),
        ("tools-light", Appearance::Light),
    ] {
        let updates = updates.clone();
        let image = render_offscreen(appearance, size(1440., 900.), move |window, cx| {
            crate::shell::init(cx);
            let store = Rc::new(MemoryLayoutStore::default());
            cx.new(|cx| {
                let shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                let chat = cx.new(|cx| {
                    let mut chat = ChatTab::new(SessionId("s1".into()), window, cx);
                    chat.set_preview(fixture_info(), "Claude Code", cx);
                    chat.set_clock(NOW);
                    chat.apply((1..).zip(updates).collect(), cx);
                    for ix in [3, 7, 8] {
                        chat.expand(ix);
                    }
                    chat
                });
                shell.dock().update(cx, |dock, cx| {
                    dock.open_tab(coqo_ui::dock::AnyTab::new(chat), window, cx);
                });
                shell
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

/// Renders images in a chat (#745): a sent screenshot as a thumbnail in the
/// user's bubble, and two images waiting in the composer, as
/// `coqo-images-<appearance>.png` in `$COQO_SHOT_DIR` (default: the system
/// temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn images_screenshots() {
    use base64::Engine as _;
    use coqo_agents::model::{SessionId, SessionUpdate};
    use coqo_ui::test::render_offscreen;

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    // Something like a screenshot: a title bar, a panel and a warning.
    let shot = |width: u32, height: u32, accent: [u8; 3]| {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            let bar = y < height / 8;
            let panel =
                x > width / 10 && x < width * 9 / 10 && y > height / 4 && y < height * 3 / 4;
            image::Rgb(if bar {
                accent
            } else if panel {
                [236, 232, 225]
            } else {
                [38, 39, 44]
            })
        });
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(out.into_inner());
        ContentBlock::Image {
            mime_type: "image/png".into(),
            data,
            uri: None,
        }
    };
    let updates = vec![
        SessionUpdate::UserMessage {
            from: None,
            content: vec![
                shot(320, 200, [217, 142, 142]),
                ContentBlock::text("The checkout page shows this error after I apply a coupon."),
            ],
        },
        SessionUpdate::TurnStarted { turn: 1 },
        SessionUpdate::AgentMessageChunk {
            content: ContentBlock::text(
                "The banner says the coupon total went negative. `apply_coupon` subtracts \
                 the discount before the cap in `src/cart.rs`, so a coupon larger than the \
                 order wraps around.",
            ),
        },
        SessionUpdate::TurnEnded {
            turn: 1,
            stop_reason: StopReason::EndTurn,
            error: None,
        },
    ];
    for (name, appearance) in [
        ("images-dark", Appearance::Dark),
        ("images-light", Appearance::Light),
    ] {
        let updates = updates.clone();
        let pending = vec![
            (
                "cart-after.png",
                shot(300, 180, [143, 179, 217]),
                "1568×940 · 412 KB",
            ),
            (
                "Pasted image",
                shot(200, 200, [157, 191, 158]),
                "800×800 · 96 KB",
            ),
        ];
        let image = render_offscreen(appearance, size(1440., 900.), move |window, cx| {
            crate::shell::init(cx);
            let store = Rc::new(MemoryLayoutStore::default());
            cx.new(|cx| {
                let shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                let chat = cx.new(|cx| {
                    let mut chat = ChatTab::new(SessionId("s1".into()), window, cx);
                    chat.set_preview(fixture_info(), "Claude Code", cx);
                    chat.apply((1..).zip(updates).collect(), cx);
                    chat.set_preview_images(pending);
                    chat.composer().clone().update(cx, |c, cx| {
                        c.set_text("Here is the page after your fix", window, cx)
                    });
                    chat
                });
                shell.dock().update(cx, |dock, cx| {
                    dock.open_tab(coqo_ui::dock::AnyTab::new(chat), window, cx);
                });
                shell
            })
        })
        .expect("offscreen render");
        let path = dir.join(format!("coqo-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}

#[test]
fn acceptance_criteria_show_in_the_panel_and_the_user_can_mark_them() {
    // About the panel's cards: the panel is shown, as for a user who
    // keeps it open.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    use coqo_agents::model::{
        CriterionAuthor, CriterionEvidence, CriterionInput, CriterionStatus, SetCriteriaParams,
    };
    let next = Arc::new(Notify::new());
    let provider =
        ScriptedProvider::new().turn([Step::Wait(next.clone()), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.frame(|window, _| {
        assert!(window.try_find("chat-criteria").is_some(), "the empty card");
        assert!(window.try_find(("chat-criterion", 0usize)).is_none());
    });
    ui.send(&chat, "Add the volume discount");
    ui.wait_for("the turn", |ui| running(ui, &chat));
    let id = ui.listed()[0].id.clone();

    // The agent registers two criteria and verifies one (as the MCP tool
    // does, through the manager).
    let manager = &fixture.daemon.manager;
    manager
        .set_criteria(
            SetCriteriaParams {
                session: id.clone(),
                criteria: vec![
                    CriterionInput {
                        text: Some("100+ units get 10% off".into()),
                        status: Some(CriterionStatus::Met),
                        evidence: Some(vec![CriterionEvidence {
                            text: "test volume_discount passes".into(),
                            path: Some("src/main.rs".into()),
                            line: Some(1),
                        }]),
                        ..CriterionInput::default()
                    },
                    CriterionInput {
                        text: Some("Discount capped at 500 EUR".into()),
                        ..CriterionInput::default()
                    },
                ],
                replace: true,
            },
            CriterionAuthor::Agent,
        )
        .unwrap();
    ui.wait_for("the criteria", |ui| {
        ui.cx.read(|cx| chat.read(cx).criteria(cx).len()) == 2
    });
    ui.frame(|window, _| {
        assert!(window.try_find(("chat-criterion", 0usize)).is_some());
        assert!(window.try_find(("chat-criterion", 1usize)).is_some());
        assert!(window.try_find("chat-criteria-count").is_some());
        // Folded: the title line only.
        assert!(
            window
                .try_find(name("chat-criterion-evidence-0-0"))
                .is_none()
        );
    });
    // Clicking the title unfolds it to the evidence, and again folds it.
    ui.frame(|window, cx| window.click(("chat-criterion-title", 0usize), cx));
    ui.frame(|window, _| {
        assert!(
            window
                .try_find(name("chat-criterion-evidence-0-0"))
                .is_some()
        );
    });
    ui.frame(|window, cx| window.click(("chat-criterion-title", 0usize), cx));
    ui.frame(|window, _| {
        assert!(
            window
                .try_find(name("chat-criterion-evidence-0-0"))
                .is_none()
        );
    });
    ui.frame(|window, cx| window.click(("chat-criterion-title", 0usize), cx));
    ui.frame(|window, cx| window.click(("chat-criterion-title", 1usize), cx));
    ui.frame(|window, _| {
        assert!(
            window
                .try_find(("chat-criterion-by-user", 1usize))
                .is_none()
        );
    });

    // The user marks the pending one met: the daemon has it, as theirs.
    ui.frame(|window, cx| window.click(("chat-criterion-mark", 1usize), cx));
    ui.wait_for("the user's mark", |ui| {
        ui.cx
            .read(|cx| chat.read(cx).criteria(cx).get(1).map(|c| c.status))
            == Some(CriterionStatus::Met)
    });
    let snapshot = manager.snapshot(&id).unwrap();
    assert_eq!(snapshot.info.criteria[1].changed_by, CriterionAuthor::User);
    ui.frame(|window, _| {
        assert!(
            window
                .try_find(("chat-criterion-by-user", 1usize))
                .is_some()
        );
    });

    // Evidence with a file opens it.
    ui.frame(|window, cx| window.click(name("chat-criterion-evidence-0-0"), cx));
    let ws = ui.cx.read(|cx| {
        Workspaces::global(cx)
            .unwrap()
            .read(cx)
            .current()
            .unwrap()
            .clone()
    });
    let key = editor::key(&ws.id, ws.roots[0].id, "src/main.rs");
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    ui.wait_for("the file tab", |ui| {
        ui.cx
            .read(|cx| dock.read(cx).find_tab(editor::KIND, &key, cx).is_some())
    });
    next.notify_one();
    ui.wait_for("the end of the turn", |ui| !running(ui, &chat));
}

#[test]
fn dragging_the_panel_edge_resizes_the_session_panel_within_limits() {
    // About the panel's cards: the panel is shown, as for a user who
    // keeps it open.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    let panel = |ui: &mut Ui| ui.frame(|w, _| w.find("chat-session-panel").bounds().size.width);
    assert_eq!(panel(&mut ui), px(300.));
    let drag_to = |ui: &mut Ui, x: f32| {
        let handle = ui.frame(|w, _| w.find("chat-panel-handle").bounds().center());
        ui.frame(|w, cx| w.drag(handle, Point::new(px(x), handle.y), cx));
        ui.cx.run_until_parked();
    };
    // Wider by 100 to the left.
    let handle = ui.frame(|w, _| w.find("chat-panel-handle").bounds().center());
    drag_to(&mut ui, f32::from(handle.x) - 100.);
    assert!((panel(&mut ui) - px(400.)).abs() <= px(1.));
    // No narrower than the minimum, no wider than the maximum.
    drag_to(&mut ui, 1430.);
    assert_eq!(panel(&mut ui), px(220.));
    // Dragged all the way left, the transcript keeps its 320: the panel
    // stops there, or at its 720 if the tab is wide enough to leave more
    // (with the slim sidebar of #1164 it is, at 1440 px).
    drag_to(&mut ui, 0.);
    let width = ui.cx.read(|cx| chat.read(cx).panel_width());
    assert!(width <= px(720.));
    let transcript = ui.frame(|w, _| w.find("chat-transcript").bounds().size.width);
    assert!(transcript >= px(319.), "{transcript:?}");
    assert!(
        (transcript - px(320.)).abs() <= px(1.) || width == px(720.),
        "{transcript:?} {width:?}"
    );
}

#[test]
fn uncovered_hunks_are_flagged_and_open_their_lines() {
    // About the panel's cards: the panel is shown, as for a user who
    // keeps it open.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    use coqo_ui::gpui::SharedString;

    let next = Arc::new(Notify::new());
    let provider =
        ScriptedProvider::new().turn([Step::Wait(next.clone()), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Add the volume discount");
    ui.wait_for("the turn", |ui| running(ui, &chat));
    let id = ui.listed()[0].id.clone();
    let ws = ui.cx.read(|cx| {
        Workspaces::global(cx)
            .unwrap()
            .read(cx)
            .current()
            .unwrap()
            .clone()
    });
    let mut summary = walkthrough_summary(&id.0, "Volume discount", "src/other.rs", 0);
    summary.start.as_mut().unwrap().root = ws.roots[0].id;
    let mut coverage = incomplete_coverage("src/main.rs");
    for h in &mut coverage.uncovered {
        h.root = ws.roots[0].id;
    }
    summary.coverage = Some(coverage.clone());
    fixture
        .daemon
        .manager
        .record_walkthrough(&id, summary.clone())
        .unwrap();
    ui.wait_for("the card", |ui| {
        ui.cx
            .read(|cx| chat.read(cx).transcript().walkthroughs.len())
            == 1
    });
    let card = ui
        .cx
        .read(|cx| {
            chat.read(cx)
                .transcript()
                .entries
                .iter()
                .position(|e| matches!(e, Entry::Walkthrough(_)))
        })
        .unwrap();
    assert_eq!(super::tab::coverage_label(&coverage), "Coverage 7/9 hunks");
    let hunk = |k: usize| SharedString::from(format!("chat-walkthrough-hunk-{card}-{k}"));
    let chip = ("chat-walkthrough-coverage-chip", card);
    // No standing banner: the rose chip holds the uncovered hunks.
    ui.frame(|window, _| {
        assert!(window.try_find(chip).is_some(), "the rose chip");
        assert!(
            window
                .try_find(("chat-walkthrough-coverage", card))
                .is_none(),
            "no banner until the chip is opened"
        );
        assert!(window.try_find(hunk(0)).is_none());
        assert!(
            window
                .try_find(("chat-walkthrough-coverage-row", 0usize))
                .is_some()
        );
        assert!(window.try_find("chat-walkthrough-row-hunk-0-0").is_some());
    });
    let open_list = |ui: &mut Ui| {
        ui.frame(|window, cx| window.click(chip, cx));
        ui.cx.run_until_parked();
    };
    open_list(&mut ui);
    ui.frame(|window, _| {
        let list = window.find(("chat-walkthrough-coverage", card)).bounds();
        let under = window.find(chip).bounds();
        assert!(list.top() >= under.bottom(), "it floats under the chip");
        assert!(
            list.right() <= under.right() + px(1.),
            "aligned to the chip"
        );
        assert!(window.try_find(hunk(0)).is_some());
        assert!(window.try_find(hunk(1)).is_some());
        assert!(window.try_find(("chat-walkthrough-ask", card)).is_some());
    });
    // The chip did not open the player.
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    let player = crate::walkthrough::player::key(&summary.id);
    let player_open = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            dock.read(cx)
                .find_tab(crate::walkthrough::player::KIND, &player, cx)
                .is_some()
        })
    };
    assert!(
        !player_open(&mut ui),
        "the chip opens its list, not the player"
    );
    // The chip closes it again, and so does a click elsewhere.
    open_list(&mut ui);
    assert!(ui.cx.read(|cx| chat.read(cx).coverage_open()).is_none());
    open_list(&mut ui);
    assert_eq!(ui.cx.read(|cx| chat.read(cx).coverage_open()), Some(card));
    ui.frame(|window, cx| window.click("chat-composer", cx));
    ui.cx.run_until_parked();
    assert!(ui.cx.read(|cx| chat.read(cx).coverage_open()).is_none());
    ui.frame(|window, _| {
        assert!(
            window
                .try_find(("chat-walkthrough-coverage", card))
                .is_none()
        );
    });

    // "Ask … to explain it" during a turn: the request waits in the
    // composer for the user to send, and the list closes.
    open_list(&mut ui);
    ui.frame(|window, cx| window.click(("chat-walkthrough-ask", card), cx));
    ui.cx.run_until_parked();
    let text = ui.composer_text(&chat);
    assert!(
        text.starts_with("Your walkthrough \"Volume discount\""),
        "{text}"
    );
    assert!(text.contains("\n- src/main.rs:1 (+1)"), "{text}");
    assert!(
        text.contains("\n- src/main.rs:3-4 (+2 \u{2212}1)"),
        "{text}"
    );
    assert!(ui.cx.read(|cx| chat.read(cx).coverage_open()).is_none());

    open_list(&mut ui);
    // A hunk opens its lines (not the walkthrough's start).
    ui.frame(|window, cx| window.click(hunk(0), cx));
    let key = editor::key(&ws.id, ws.roots[0].id, "src/main.rs");
    ui.wait_for("the hunk's file", |ui| {
        ui.cx
            .read(|cx| dock.read(cx).find_tab(editor::KIND, &key, cx).is_some())
    });
    assert!(
        !player_open(&mut ui),
        "the card did not open the player too"
    );
    assert!(
        ui.cx.read(|cx| chat.read(cx).coverage_open()).is_none(),
        "the list closed after the link"
    );
    next.notify_one();
    ui.wait_for("the end of the turn", |ui| !running(ui, &chat));
}

/// Esc with the coverage card open closes the card and does nothing else
/// (workbench.md, "Transient popups"): the running turn goes on and the
/// composer keeps its draft, from the composer and from the chat's own
/// Stop binding alike. With the card closed, Esc stops the turn as before.
#[test]
fn escape_closes_the_coverage_card_before_it_stops_the_turn() {
    let never = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn([Step::Wait(never.clone())]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Add the volume discount");
    ui.wait_for("the turn", |ui| running(ui, &chat));
    let id = ui.listed()[0].id.clone();
    let root = ui.cx.read(|cx| {
        Workspaces::global(cx)
            .unwrap()
            .read(cx)
            .current()
            .unwrap()
            .roots[0]
            .id
    });
    let mut summary = walkthrough_summary(&id.0, "Volume discount", "src/other.rs", 0);
    summary.start.as_mut().unwrap().root = root;
    let mut coverage = incomplete_coverage("src/main.rs");
    for h in &mut coverage.uncovered {
        h.root = root;
    }
    summary.coverage = Some(coverage);
    fixture
        .daemon
        .manager
        .record_walkthrough(&id, summary)
        .unwrap();
    ui.wait_for("the card", |ui| {
        ui.cx
            .read(|cx| chat.read(cx).transcript().walkthroughs.len())
            == 1
    });
    let card = ui
        .cx
        .read(|cx| {
            chat.read(cx)
                .transcript()
                .entries
                .iter()
                .position(|e| matches!(e, Entry::Walkthrough(_)))
        })
        .unwrap();
    let chip = ("chat-walkthrough-coverage-chip", card);
    let open = |ui: &mut Ui| {
        ui.frame(|window, cx| window.click(chip, cx));
        ui.cx.run_until_parked();
        assert_eq!(ui.cx.read(|cx| chat.read(cx).coverage_open()), Some(card));
    };
    let closed = |ui: &mut Ui| {
        ui.cx.read(|cx| chat.read(cx).coverage_open()).is_none()
            && ui.frame(|window, _| {
                window
                    .try_find(("chat-walkthrough-coverage", card))
                    .is_none()
            })
    };

    // Esc from the composer, with a draft in it.
    ui.type_text(&chat, "a draft");
    open(&mut ui);
    ui.press("escape");
    ui.cx.run_until_parked();
    assert!(closed(&mut ui), "Esc closed the card");
    assert!(running(&mut ui, &chat), "the turn goes on");
    assert_eq!(ui.composer_text(&chat), "a draft");
    assert!(!fixture.provider.calls().contains(&Call::Cancel));

    // The chat's Stop binding (Esc outside the composer) stops at the card too.
    open(&mut ui);
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::CancelTurn), cx));
    ui.cx.run_until_parked();
    assert!(closed(&mut ui), "Esc closed the card");
    assert!(running(&mut ui, &chat), "the turn goes on");
    assert!(!fixture.provider.calls().contains(&Call::Cancel));

    // With the card closed, Esc stops the turn as it always did.
    ui.press("escape");
    ui.wait_for("the cancel", |ui| !running(ui, &chat));
    assert!(fixture.provider.calls().contains(&Call::Cancel));
}

/// A published walkthrough as the transcript carries it.
fn walkthrough_summary(
    session: &str,
    title: &str,
    path: &str,
    line: u32,
) -> coqo_protocol::methods::walkthroughs::WalkthroughSummary {
    use coqo_protocol::methods::editor::LineRange;
    use coqo_protocol::methods::walkthroughs::{
        ScopeKind, StorageMode, WalkthroughId, WalkthroughLocation, WalkthroughSummary,
    };
    use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
    WalkthroughSummary {
        id: WalkthroughId(format!("{}-0001", title.to_lowercase().replace(' ', "-"))),
        workspace: WorkspaceId("ws".into()),
        session: coqo_agents::model::SessionId(session.into()),
        title: title.into(),
        scope: ScopeKind::Worktree,
        steps: 4,
        understood: 0,
        questions: 0,
        start: Some(WalkthroughLocation {
            root: RootId(0),
            path: path.into(),
            lines: LineRange {
                start: line,
                end: line + 2,
            },
        }),
        storage: StorageMode::Local,
        coverage: None,
        created_at: 1,
        revision: 0,
    }
}

/// Coverage with two hunks of `path` (in root 0) uncovered.
fn incomplete_coverage(path: &str) -> coqo_protocol::methods::walkthroughs::WalkthroughCoverage {
    use coqo_protocol::methods::editor::LineRange;
    use coqo_protocol::methods::walkthroughs::{UncoveredHunk, WalkthroughCoverage};
    use coqo_protocol::methods::workspace::RootId;
    let hunk = |start: u32, end: u32, added: u32, removed: u32| UncoveredHunk {
        root: RootId(0),
        path: path.into(),
        new_range: LineRange { start, end },
        old_range: None,
        added,
        removed,
        whole_file: None,
        renamed_from: None,
        excerpt: "+fn free_from() -> u32 {".into(),
    };
    WalkthroughCoverage {
        total: 9,
        covered: 6,
        trivial: 1,
        uncovered: vec![hunk(0, 0, 1, 0), hunk(2, 3, 2, 1)],
        unavailable: None,
    }
}

#[test]
fn a_published_walkthrough_shows_as_a_card_and_opens_its_player() {
    // About the panel's cards: the panel is shown, as for a user who
    // keeps it open.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    let next = Arc::new(Notify::new());
    let provider =
        ScriptedProvider::new().turn([Step::Wait(next.clone()), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.frame(|window, _| {
        assert!(
            window.try_find("chat-walkthroughs").is_some(),
            "the empty card"
        );
        assert!(window.try_find(("chat-walkthrough-row", 0usize)).is_none());
    });
    ui.send(&chat, "Add the volume discount");
    ui.wait_for("the turn", |ui| running(ui, &chat));
    let id = ui.listed()[0].id.clone();
    let ws = ui.cx.read(|cx| {
        Workspaces::global(cx)
            .unwrap()
            .read(cx)
            .current()
            .unwrap()
            .clone()
    });

    // The agent publishes one (as `walkthroughs/create` records it).
    let mut summary = walkthrough_summary(&id.0, "Volume discount", "src/main.rs", 0);
    summary.start.as_mut().unwrap().root = ws.roots[0].id;
    summary.start.as_mut().unwrap().lines.end = 0;
    fixture
        .daemon
        .manager
        .record_walkthrough(&id, summary.clone())
        .unwrap();
    ui.wait_for("the card", |ui| {
        ui.cx
            .read(|cx| chat.read(cx).transcript().walkthroughs.len())
            == 1
    });
    let card = ui.cx.read(|cx| {
        chat.read(cx)
            .transcript()
            .entries
            .iter()
            .position(|e| matches!(e, Entry::Walkthrough(_)))
    });
    let card = card.expect("a walkthrough entry");
    assert_eq!(
        super::tab::published_label(&summary),
        "Walkthrough published: Volume discount · 4 steps"
    );
    ui.frame(|window, _| {
        assert!(window.try_find(("chat-walkthrough", card)).is_some());
        assert!(window.try_find(("chat-walkthrough-row", 0usize)).is_some());
    });

    // Clicking the panel's row opens the walkthrough's player (#100).
    ui.frame(|window, cx| window.click(("chat-walkthrough-row", 0usize), cx));
    let key = crate::walkthrough::player::key(&summary.id);
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    ui.wait_for("the player tab", |ui| {
        ui.cx.read(|cx| {
            dock.read(cx)
                .find_tab(crate::walkthrough::player::KIND, &key, cx)
                .is_some()
        })
    });
    next.notify_one();
    ui.wait_for("the end of the turn", |ui| !running(ui, &chat));
}

fn renaming(ui: &mut Ui) -> Option<super::rename::Place> {
    ui.cx.read(|cx| {
        ChatList::global(cx)
            .unwrap()
            .read(cx)
            .renaming()
            .map(|(_, place)| place)
    })
}

/// Types `text` into the open name field and presses Enter.
fn type_title(ui: &mut Ui, session: &coqo_agents::model::SessionId, text: &str) {
    let text = text.to_owned();
    let session = session.clone();
    ui.frame(|window, cx| {
        let list = ChatList::global(cx).unwrap();
        let place = list.read(cx).renaming().unwrap().1;
        let input = list
            .read(cx)
            .rename_field(&session, place, window)
            .expect("the name field");
        input.update(cx, |i, cx| i.set_text(text, window, cx));
    });
    ui.press("enter");
}

fn stored_title(fixture: &Fixture, session: &coqo_agents::model::SessionId) -> Option<String> {
    fixture.daemon.manager.snapshot(session).unwrap().info.title
}

#[test]
fn a_chat_is_titled_by_its_first_prompt_and_renamed_in_place() {
    let provider = ScriptedProvider::new()
        .turn([chunk("On it"), Step::Stop(StopReason::EndTurn)])
        .turn([
            Step::Update(AgentUpdate::Title("The agent's title".into())),
            Step::Stop(StopReason::EndTurn),
        ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    let session = ui.cx.read(|cx| chat.read(cx).session().clone());
    assert_eq!(ui.listed()[0].title, None);

    // The sidebar row shows the derived title from `sessions/changes`.
    ui.send(&chat, "Fix the **flaky** login test\n\nIt fails on CI.");
    ui.wait_for("the derived title", |ui| {
        ui.listed()[0].title.as_deref() == Some("Fix the flaky login test") && !running(ui, &chat)
    });
    assert_eq!(
        ui.cx
            .read(|cx| coqo_ui::dock::TabItem::title(chat.read(cx), cx)),
        "Fix the flaky login test"
    );

    // A double-click on the tab label opens the name field there.
    ui.frame(|window, cx| window.double_click("chat-tab-title", cx));
    assert_eq!(renaming(&mut ui), Some(super::rename::Place::Tab));
    assert!(ui.shows("chat-tab-rename"));
    type_title(&mut ui, &session, "  Login test  ");
    ui.wait_for("the renamed chat", |ui| {
        ui.listed()[0].title.as_deref() == Some("Login test")
    });
    assert_eq!(renaming(&mut ui), None);
    assert!(!ui.shows("chat-tab-rename"));
    assert_eq!(
        stored_title(&fixture, &session).as_deref(),
        Some("Login test")
    );
    // The focus is back in the composer.
    let composer = ui.cx.read(|cx| chat.read(cx).composer().clone());
    ui.frame(|window, cx| {
        assert!(composer.read(cx).focus_handle(cx).is_focused(window));
    });

    // The agent's own title no longer replaces the user's.
    ui.send(&chat, "go on");
    ui.wait_for("the second turn", |ui| {
        !running(ui, &chat) && fixture.provider.calls().len() >= 3
    });
    assert_eq!(
        stored_title(&fixture, &session).as_deref(),
        Some("Login test")
    );

    // F2 in the chat opens it too; Esc leaves the title as it was.
    ui.press("f2");
    assert_eq!(renaming(&mut ui), Some(super::rename::Place::Tab));
    ui.press("escape");
    assert_eq!(renaming(&mut ui), None);
    assert_eq!(ui.listed()[0].title.as_deref(), Some("Login test"));

    // A double-click on the CHATS row renames it there.
    let row = format!("chat-row-{session}");
    ui.frame(|window, cx| window.double_click(name(&row), cx));
    assert_eq!(renaming(&mut ui), Some(super::rename::Place::Row));
    assert!(ui.shows("chat-row-rename"));
    type_title(&mut ui, &session, "Login flake");
    ui.wait_for("the row's new title", |ui| {
        ui.listed()[0].title.as_deref() == Some("Login flake")
    });
    assert_eq!(
        stored_title(&fixture, &session).as_deref(),
        Some("Login flake")
    );
    // An empty title changes nothing.
    ui.frame(|window, cx| window.double_click(name(&row), cx));
    type_title(&mut ui, &session, "   ");
    assert_eq!(renaming(&mut ui), None);
    assert_eq!(ui.listed()[0].title.as_deref(), Some("Login flake"));
}

/// #304: features that start their own session (questions, a review sent
/// to a new chat, commit drafts) go to Claude Code (`claude-acp`) even
/// when another provider is available and listed first.
#[test]
fn features_prefer_the_claude_code_provider() {
    use coqo_agents::model::{ProviderInfo, ProviderKind};

    let provider = |id: &str, available: bool| ProviderInfo {
        id: id.into(),
        name: id.into(),
        kind: ProviderKind::Acp,
        description: None,
        available,
        capabilities: None,
        status: None,
        roles: Default::default(),
    };
    assert_eq!(super::PREFERRED_PROVIDER, "claude-acp");
    let pick =
        |providers: &[ProviderInfo]| super::preferred_provider(providers).map(|p| p.id.clone());

    let both = [provider("codex", true), provider("claude-acp", true)];
    assert_eq!(pick(&both).as_deref(), Some("claude-acp"));
    // Not set up: the first available one instead.
    let claude_down = [provider("codex", true), provider("claude-acp", false)];
    assert_eq!(pick(&claude_down).as_deref(), Some("codex"));
    assert_eq!(pick(&[provider("claude-acp", false)]), None);
}

// ---- retry, fork, reopen, ended chats (#67) ---------------------------------------

fn closed_listed(ui: &mut Ui) -> Vec<SessionInfo> {
    ui.cx
        .read(|cx| ChatList::global(cx).unwrap().read(cx).closed().to_vec())
}

fn close_session(fixture: &Fixture, session: &coqo_agents::model::SessionId) {
    let manager = fixture.daemon.manager.clone();
    let session = session.clone();
    fixture
        .daemon
        ._runtime
        .block_on(async move { manager.close(&session).await.unwrap() });
}

fn first_text(content: &[ContentBlock]) -> &str {
    match content.first() {
        Some(ContentBlock::Text { text }) => text,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_failed_turn_retries_and_a_prompt_forks_into_a_new_chat() {
    let provider = ScriptedProvider::new()
        .turn([Step::Fail("Overloaded".into())])
        .turn([chunk("Fixed"), Step::Stop(StopReason::EndTurn)])
        .turn([chunk("Forked"), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Fix the login test");
    ui.wait_for("Retry", |ui| !running(ui, &chat) && ui.shows("chat-retry"));
    ui.frame(|window, cx| window.click("chat-retry", cx));
    ui.wait_for("the retried turn", |ui| {
        ui.agent_text(&chat) == "Fixed" && !running(ui, &chat)
    });
    assert!(
        !ui.shows("chat-retry"),
        "only after a failed or stopped turn"
    );
    let prompt = vec![ContentBlock::text("Fix the login test")];
    assert_eq!(prompts(&fixture.provider), [prompt.clone(), prompt.clone()]);

    // "Fork from here" on the retried prompt: a new chat with what came
    // before it, and the prompt in its composer.
    let users: Vec<usize> = ui
        .entries(&chat)
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, Entry::User { .. }))
        .map(|(ix, _)| ix)
        .collect();
    assert_eq!(users.len(), 2);
    // It shows while the prompt is hovered.
    ui.frame(|window, cx| window.hover(ElementId::from(("chat-user", users[1])), cx));
    ui.frame(|window, cx| window.click(ElementId::from(("chat-fork", users[1])), cx));
    ui.wait_for("the fork", |ui| {
        ui.chats().len() == 2 && ui.listed().len() == 2
    });
    let fork = ui
        .chats()
        .into_iter()
        .find(|c| c != &chat)
        .expect("the fork's tab");
    // The draft is set as the tab opens; the notice comes later, with the
    // daemon's replay of the new session (`StartedFrom`) (#894).
    ui.wait_for("the fork's draft and its notice", |ui| {
        ui.composer_text(&fork) == "Fix the login test"
            && matches!(
                ui.entries(&fork).first(),
                Some(Entry::Notice { kind: NoticeKind::Info, text })
                    if text.starts_with("Continues \u{201c}Fix the login test\u{201d}")
            )
    });
    ui.send(&fork, "Fix the login test, and the signup one");
    ui.wait_for("the fork's answer", |ui| ui.agent_text(&fork) == "Forked");
    let sent = prompts(&fixture.provider);
    let context = first_text(&sent[2]);
    assert!(context.contains("User: Fix the login test"), "{context}");
    assert_eq!(
        context.matches("User: ").count(),
        1,
        "before the fork point only"
    );
    assert_eq!(
        sent[2][1],
        ContentBlock::text("Fix the login test, and the signup one")
    );
}

#[test]
fn a_closed_chat_reopens_from_history_and_an_ended_one_continues_in_a_new_chat() {
    use coqo_agents::ProviderError;

    let provider = ScriptedProvider::new()
        .fail_resume(ProviderError::SessionLost("Session not found".into()))
        .turn([chunk("One"), Step::Stop(StopReason::EndTurn)])
        .turn([chunk("Two"), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    let session = ui.cx.read(|cx| chat.read(cx).session().clone());
    ui.send(&chat, "Remember the code word");
    ui.wait_for("the answer", |ui| {
        ui.agent_text(&chat) == "One" && !running(ui, &chat)
    });

    // Closed: it moves to HISTORY, and the tab offers Reopen.
    close_session(&fixture, &session);
    ui.wait_for("HISTORY", |ui| {
        ui.listed().is_empty() && closed_listed(ui).len() == 1 && ui.shows("chat-history")
    });
    assert!(ui.shows("chat-reopen"));
    let row = format!("chat-closed-{session}");
    assert!(!ui.shows(&row), "collapsed");
    ui.frame(|window, cx| window.click("chat-history", cx));
    assert!(ui.shows(&row));
    ui.frame(|window, cx| window.click(name(&row), cx));
    ui.wait_for("the reopened chat", |ui| {
        ui.listed().len() == 1 && closed_listed(ui).is_empty() && !ui.shows("chat-reopen")
    });
    assert!(ui.shows("chat-composer"));

    // The agent lost the session (as after a daemon restart): the chat
    // ends, and offers a new chat with its context, taking the text along.
    ui.send(&chat, "What was it?");
    ui.wait_for("the ended chat", |ui| ui.shows("chat-continue"));
    assert!(ui.shows("chat-ended"));
    assert!(!ui.shows("chat-error"), "the ended notice says it");
    assert_eq!(ui.composer_text(&chat).trim(), "What was it?");
    // The daemon ends the chat before it answers the prompt: until that
    // answer puts the text back, "Start a new chat" isn't offered, or the
    // new chat would start without it (#1050).
    ui.frame(|_, cx| chat.update(cx, |c, cx| c.set_sending(true, cx)));
    assert!(ui.shows("chat-ended") && !ui.shows("chat-continue"));
    ui.frame(|_, cx| chat.update(cx, |c, cx| c.set_sending(false, cx)));
    assert!(ui.shows("chat-continue"));
    ui.frame(|window, cx| window.click("chat-continue", cx));
    ui.wait_for("the new chat", |ui| ui.chats().len() == 2);
    let next = ui
        .chats()
        .into_iter()
        .find(|c| c != &chat)
        .expect("the new chat's tab");
    ui.wait_for("its draft", |ui| ui.composer_text(&next) == "What was it?");
    ui.press("enter");
    ui.wait_for("its answer", |ui| ui.agent_text(&next) == "Two");
    let sent = prompts(&fixture.provider);
    let last = sent.last().unwrap();
    assert!(first_text(last).contains("User: Remember the code word\n\nAssistant: One"));
    assert_eq!(last[1], ContentBlock::text("What was it?"));
}

#[test]
fn the_chat_lists_close_button_closes_the_chat() {
    // The row's × (#883): the chat closes and moves to HISTORY.
    let provider = ScriptedProvider::new().turn([chunk("One"), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Remember the code word");
    ui.wait_for("the answer", |ui| {
        ui.agent_text(&chat) == "One" && !running(ui, &chat)
    });
    assert!(ui.frame(|window, _| window.try_find(("chat-row-close", 0usize)).is_some()));
    ui.frame(|window, cx| window.click(("chat-row-close", 0usize), cx));
    ui.wait_for("HISTORY", |ui| {
        ui.listed().is_empty() && closed_listed(ui).len() == 1
    });
    assert!(ui.shows("chat-reopen"), "its tab stays, and offers Reopen");
}

#[test]
fn a_thread_message_is_summed_up_in_its_first_line() {
    use coqo_protocol::methods::questions::{QuestionId, ThreadPrompt};

    use super::tab::asked_summary;

    let prompt = |first, body: &str| ThreadPrompt {
        thread: QuestionId(4),
        places: vec!["src/cart-v2.rs:16-17".into()],
        first,
        body: body.into(),
    };
    assert_eq!(
        asked_summary(&prompt(true, "Why cap it?")),
        "You asked about src/cart-v2.rs:16–17: Why cap it?"
    );
    assert_eq!(
        asked_summary(&prompt(false, "Should it stay?\n\nIt looks odd.")),
        "Follow-up on src/cart-v2.rs:16–17: Should it stay?…"
    );
    let long = "word ".repeat(40);
    let summary = asked_summary(&prompt(true, &long));
    assert!(
        summary.ends_with('…') && summary.chars().count() < 160,
        "{summary}"
    );
}

// ---- agent questions (#339) ---------------------------------------------------

fn agent_question(
    id: &str,
    question: &str,
    kind: AgentQuestionKind,
    options: &[&str],
    other: bool,
    required: bool,
) -> AgentQuestion {
    AgentQuestion {
        id: id.into(),
        header: None,
        question: question.into(),
        kind,
        options: options
            .iter()
            .map(|v| QuestionChoice {
                value: (*v).into(),
                label: (*v).into(),
                description: Some(format!("About {v}")),
                preview: None,
            })
            .collect(),
        other,
        required,
        anchor: None,
    }
}

fn colour() -> AgentQuestion {
    agent_question(
        "question_0",
        "Which colour?",
        AgentQuestionKind::Single,
        &["Red", "Blue"],
        false,
        false,
    )
}

fn questions(questions: Vec<AgentQuestion>) -> Step {
    Step::Permission(PermissionAsk {
        title: "Question".into(),
        tool_call: None,
        options: Vec::new(),
        questions,
    })
}

fn answer(id: &str, picks: &[&str], text: Option<&str>) -> QuestionAnswer {
    QuestionAnswer {
        id: id.into(),
        picks: picks.iter().map(|p| (*p).to_owned()).collect(),
        text: text.map(str::to_owned),
    }
}

/// The waiting question card's entry and request.
fn question_card(ui: &mut Ui, chat: &Entity<ChatTab>) -> Option<(usize, PermissionRequestId)> {
    ui.entries(chat)
        .iter()
        .enumerate()
        .find_map(|(ix, e)| match e {
            Entry::Permission {
                request,
                outcome: None,
                ..
            } if request.is_question() => Some((ix, request.id)),
            _ => None,
        })
}

fn outcome_at(ui: &mut Ui, chat: &Entity<ChatTab>, ix: usize) -> Option<PermissionOutcome> {
    match &ui.entries(chat)[ix] {
        Entry::Permission { outcome, .. } => outcome.clone(),
        _ => None,
    }
}

fn wait_card_focus(ui: &mut Ui, chat: &Entity<ChatTab>) {
    ui.wait_for("the focus on the question card", |ui| {
        let chat = chat.clone();
        ui.frame(|window, cx| chat.read(cx).question_focused(window))
    });
}

fn wait_field_focus(ui: &mut Ui, chat: &Entity<ChatTab>, id: PermissionRequestId, q: &str) {
    ui.wait_for("the focus in the answer field", |ui| {
        let chat = chat.clone();
        ui.frame(|window, cx| {
            chat.read(cx)
                .question_input(id, q)
                .is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(window))
        })
    });
}

fn picks(ui: &mut Ui, chat: &Entity<ChatTab>, id: PermissionRequestId, q: &str) -> Vec<String> {
    ui.cx.read(|cx| chat.read(cx).question_picks(id, q))
}

fn question_error(ui: &mut Ui, chat: &Entity<ChatTab>, id: PermissionRequestId) -> Option<String> {
    ui.cx.read(|cx| chat.read(cx).question_error(id))
}

/// The agent writes Markdown: the card renders it (the question, each
/// option's label and description, the header) as the transcript does, and
/// the one-line places get it as plain text. While it waits the card is the
/// state: no "Waiting for your answer" line on it or under it, while the
/// session, the tab and the list still say it waits.
#[test]
fn a_question_card_renders_the_agents_markdown_and_is_the_state() {
    let mut q = agent_question(
        "question_0",
        "**Test question.** Is `cart.rs` [the place](https://example.com/cart)?",
        AgentQuestionKind::Single,
        &["yes", "no"],
        true,
        false,
    );
    q.header = Some("**Place**".into());
    q.options[0].label = "**Yes**, in `cart.rs`".into();
    q.options[0].description = Some("Keeps it _with_ the cart".into());
    let provider = ScriptedProvider::new().turn([
        questions(vec![q]),
        chunk("Thanks"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Ask me");
    ui.wait_for("the question card", |ui| question_card(ui, &chat).is_some());
    let (ix, id) = question_card(&mut ui, &chat).unwrap();
    ui.wait_for("waiting for input", |ui| {
        ui.listed()[0].state == AgentState::NeedsInput
    });

    // One-line places: plain text, no markers.
    assert_eq!(
        ui.listed()[0].state_reason.as_deref(),
        Some("Waiting for your answer: Test question. Is cart.rs the place?")
    );
    let status = ui.cx.read(|cx| chat.read(cx).status_line(cx));
    assert_eq!(
        status.as_deref(),
        Some("Waiting for your answer: Test question. Is cart.rs the place?")
    );

    // The card renders the Markdown, and is the state.
    for el in [
        format!("chat-agent-question-{ix}-question_0-text"),
        format!("chat-agent-question-{ix}-question_0-yes"),
    ] {
        assert!(ui.shows(&el), "{el}");
    }
    ui.frame(|window, _| {
        assert!(
            window
                .try_find(("chat-agent-question-status", ix))
                .is_none(),
            "no waiting line on the card"
        );
        assert!(
            window.try_find("chat-tab-badge").is_some(),
            "the tab says it waits"
        );
    });
    assert!(
        !ui.entries(&chat)
            .iter()
            .any(|e| matches!(e, Entry::Notice { .. })),
        "no notice under the card: {:?}",
        ui.entries(&chat)
    );

    // An option with Markdown in it still picks with a click.
    ui.frame(|window, cx| {
        window.click(
            name(&format!("chat-agent-question-{ix}-question_0-yes")),
            cx,
        )
    });
    ui.cx.run_until_parked();
    assert_eq!(picks(&mut ui, &chat, id, "question_0"), ["yes"]);
    ui.frame(|window, cx| window.click(name(&format!("chat-agent-question-{ix}-send")), cx));
    ui.wait_for("the answer", |ui| outcome_at(ui, &chat, ix).is_some());
    // Answered, the card says so.
    ui.wait_for("the answered card", |ui| {
        ui.frame(|window, _| {
            window
                .try_find(("chat-agent-question-status", ix))
                .is_some()
        })
    });
}

#[test]
fn a_question_card_is_answered_with_keys_picks_and_typed_text() {
    let provider = ScriptedProvider::new().turn([
        questions(vec![
            agent_question(
                "question_0",
                "Which colour?",
                AgentQuestionKind::Single,
                &["Red", "Blue"],
                true,
                false,
            ),
            agent_question(
                "question_1",
                "Which pets?",
                AgentQuestionKind::Multi,
                &["Cat", "Dog", "Axolotl"],
                false,
                false,
            ),
        ]),
        chunk("Thanks"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Ask me");
    ui.wait_for("the question card", |ui| question_card(ui, &chat).is_some());
    let (ix, id) = question_card(&mut ui, &chat).unwrap();

    // The session waits for input, with the question as the reason, in the
    // list and on the tab.
    ui.wait_for("waiting for input", |ui| {
        ui.listed()[0].state == AgentState::NeedsInput
    });
    assert_eq!(
        ui.listed()[0].state_reason.as_deref(),
        Some("Waiting for your answer: Which colour?")
    );
    ui.frame(|window, _| {
        assert!(
            window.try_find("chat-tab-badge").is_some(),
            "the tab says it needs you"
        );
        assert!(window.try_find(("chat-agent-question", ix)).is_some());
        assert!(
            window.try_find(("chat-permission", ix)).is_none(),
            "not a permission card"
        );
    });
    assert!(ui.shows(&format!("chat-agent-question-{ix}-question_0-Red")));
    assert!(ui.shows(&format!("chat-agent-question-{ix}-question_0-other")));
    // Options are one tall line each, and the own-words field sits on one
    // row with the card's buttons, as the in-code card (#1223).
    ui.frame(|window, cx| {
        let m = coqo_ui::ActiveTokens::tokens(cx).metrics.clone();
        let option = window
            .find(name(&format!("chat-agent-question-{ix}-question_0-Red")))
            .bounds();
        assert_eq!(option.size.height, m.row_height_lg, "{option:?}");
        let field = window
            .find(name(&format!("chat-agent-question-{ix}-question_0-other")))
            .bounds();
        let next = window
            .find(name(&format!("chat-agent-question-{ix}-send")))
            .bounds();
        assert_eq!(field.center().y, next.center().y, "{field:?} {next:?}");
        assert_eq!(field.size.height, next.size.height, "one height");
    });
    // A card with several questions is a wizard: one at a time (#1112).
    assert!(!ui.shows(&format!("chat-agent-question-{ix}-question_1-Cat")));
    assert!(ui.shows(&format!("chat-agent-question-{ix}-step")));
    assert!(!ui.shows(&format!("chat-agent-question-{ix}-back")));
    wait_card_focus(&mut ui, &chat);

    // A number picks; Down goes on into the "Other" field, where digits are
    // text, not picks (#266).
    ui.press("2");
    assert_eq!(picks(&mut ui, &chat, id, "question_0"), ["Blue"]);
    ui.press("down");
    wait_field_focus(&mut ui, &chat, id, "question_0");
    ui.frame(|window, cx| window.input("Teal 1", cx));
    ui.cx.run_until_parked();
    assert_eq!(picks(&mut ui, &chat, id, "question_0"), ["Blue"]);
    let field = ui
        .cx
        .read(|cx| chat.read(cx).question_input(id, "question_0").unwrap());
    assert_eq!(ui.cx.read(|cx| field.read(cx).text(cx)), "Teal 1");

    // Down leaves the field; Next shows the second question, Back keeps the
    // first one's answers; Space and numbers tick.
    ui.press("down");
    wait_card_focus(&mut ui, &chat);
    ui.click(&format!("chat-agent-question-{ix}-send"));
    ui.wait_for("the second question", |ui| {
        ui.shows(&format!("chat-agent-question-{ix}-question_1-Cat"))
    });
    assert!(!ui.shows(&format!("chat-agent-question-{ix}-question_0-Red")));
    ui.click(&format!("chat-agent-question-{ix}-back"));
    ui.wait_for("the first question again", |ui| {
        ui.shows(&format!("chat-agent-question-{ix}-question_0-Red"))
    });
    assert_eq!(picks(&mut ui, &chat, id, "question_0"), ["Blue"]);
    ui.click(&format!("chat-agent-question-{ix}-send"));
    ui.wait_for("the second question", |ui| {
        ui.shows(&format!("chat-agent-question-{ix}-question_1-Cat"))
    });
    wait_card_focus(&mut ui, &chat);
    ui.press("space");
    ui.press("3");
    assert_eq!(picks(&mut ui, &chat, id, "question_1"), ["Cat", "Axolotl"]);
    ui.press("enter");
    ui.wait_for("the agent's thanks", |ui| ui.agent_text(&chat) == "Thanks");
    assert_eq!(
        fixture.provider.outcomes(),
        [PermissionOutcome::Answered {
            answers: vec![
                answer("question_0", &["Blue"], Some("Teal 1")),
                answer("question_1", &["Cat", "Axolotl"], None),
            ]
        }]
    );
    assert!(matches!(
        outcome_at(&mut ui, &chat, ix),
        Some(PermissionOutcome::Answered { .. })
    ));
    ui.wait_for("the focus back in the composer", |ui| {
        let chat = chat.clone();
        ui.frame(|window, cx| {
            let composer = chat.read(cx).composer().read(cx).focus_handle(cx);
            composer.is_focused(window)
        })
    });
}

#[test]
fn a_question_card_checks_numbers_and_required_answers() {
    let provider = ScriptedProvider::new().turn([
        questions(vec![
            agent_question(
                "question_0",
                "How many?",
                AgentQuestionKind::Number,
                &[],
                false,
                true,
            ),
            agent_question(
                "question_1",
                "Which colour?",
                AgentQuestionKind::Single,
                &["Red", "Blue"],
                false,
                true,
            ),
        ]),
        chunk("Noted"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Ask me");
    ui.wait_for("the question card", |ui| question_card(ui, &chat).is_some());
    let (_, id) = question_card(&mut ui, &chat).unwrap();

    // A card that starts with a typed answer puts the focus in its field.
    wait_field_focus(&mut ui, &chat, id, "question_0");
    ui.frame(|window, cx| window.input("abc", cx));
    ui.press("enter");
    ui.wait_for("the number error", |ui| {
        question_error(ui, &chat, id).is_some()
    });
    assert_eq!(
        question_error(&mut ui, &chat, id).as_deref(),
        Some("“How many?” takes a number")
    );
    let field = ui
        .cx
        .read(|cx| chat.read(cx).question_input(id, "question_0").unwrap());
    ui.frame(|window, cx| field.update(cx, |f, cx| f.set_text("3", window, cx)));
    ui.cx.run_until_parked();
    assert_eq!(
        question_error(&mut ui, &chat, id),
        None,
        "an edit clears it"
    );

    // Enter goes on to the second question; its answer is required too.
    ui.press("enter");
    wait_card_focus(&mut ui, &chat);
    ui.press("enter");
    ui.wait_for("the required error", |ui| {
        question_error(ui, &chat, id).as_deref() == Some("Answer “Which colour?” first")
    });
    ui.press("1");
    ui.press("enter");
    ui.wait_for("the agent's note", |ui| ui.agent_text(&chat) == "Noted");
    assert_eq!(
        fixture.provider.outcomes(),
        [PermissionOutcome::Answered {
            answers: vec![
                answer("question_0", &[], Some("3")),
                answer("question_1", &["Red"], None),
            ]
        }]
    );
}

#[test]
fn esc_skips_a_question_and_a_stopped_one_is_answered_as_a_message() {
    let provider = ScriptedProvider::new()
        .turn([
            questions(vec![colour()]),
            chunk("Skipped"),
            Step::Stop(StopReason::EndTurn),
        ])
        .turn([
            questions(vec![colour()]),
            chunk("Never said"),
            Step::Stop(StopReason::EndTurn),
        ])
        .turn([chunk("Blue it is"), Step::Stop(StopReason::EndTurn)]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();

    // Esc on the card skips: the agent is told, and goes on.
    ui.send(&chat, "Ask me");
    ui.wait_for("the question card", |ui| question_card(ui, &chat).is_some());
    let (ix, _) = question_card(&mut ui, &chat).unwrap();
    wait_card_focus(&mut ui, &chat);
    ui.press("escape");
    ui.wait_for("the agent going on", |ui| ui.agent_text(&chat) == "Skipped");
    assert_eq!(fixture.provider.outcomes(), [PermissionOutcome::Declined]);
    assert_eq!(
        outcome_at(&mut ui, &chat, ix),
        Some(PermissionOutcome::Declined)
    );
    turns_ended(&mut ui, &chat);

    // Stopping the turn while a question waits leaves the card answerable:
    // the answer goes as the next message.
    ui.send(&chat, "Ask again");
    ui.wait_for("the second card", |ui| question_card(ui, &chat).is_some());
    let (ix, _) = question_card(&mut ui, &chat).unwrap();
    ui.frame(|window, cx| window.click("chat-stop", cx));
    ui.wait_for("the question cancelled", |ui| {
        outcome_at(ui, &chat, ix) == Some(PermissionOutcome::Cancelled) && !running(ui, &chat)
    });
    assert!(ui.shows(&format!("chat-agent-question-{ix}-send")));
    assert!(!ui.shows(&format!("chat-agent-question-{ix}-skip")));
    let blue = format!("chat-agent-question-{ix}-question_0-Blue");
    ui.frame(|window, cx| window.click(name(&blue), cx));
    let send = format!("chat-agent-question-{ix}-send");
    ui.frame(|window, cx| window.click(name(&send), cx));
    ui.wait_for("the agent's reply", |ui| {
        ui.agent_text(&chat).ends_with("Blue it is")
    });
    assert_eq!(
        prompts(&fixture.provider).last().unwrap(),
        &[ContentBlock::text(
            "My answer to your question from before:\n\n- Which colour?: Blue"
        )]
    );
    assert!(
        !ui.shows(&format!("chat-agent-question-{ix}-send")),
        "answered once"
    );
}

#[test]
fn a_restarted_ui_shows_a_waiting_question_and_answers_it() {
    let provider = ScriptedProvider::new().turn([
        questions(vec![colour()]),
        chunk("Red it is"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let store = MemoryLayoutStore::default();
    let mut first = open_ui(&fixture, store.clone());
    let chat = first.new_chat();
    first.send(&chat, "Ask me");
    first.wait_for("the question card", |ui| question_card(ui, &chat).is_some());
    first
        .shell
        .update(&mut first.cx, |shell, cx| shell.save_now(cx));
    drop(first);

    let mut second = open_ui(&fixture, store);
    let chat = second.chat();
    second.wait_for("the waiting card", |ui| question_card(ui, &chat).is_some());
    second.wait_for("waiting for input", |ui| {
        ui.listed()[0].state == AgentState::NeedsInput
    });
    wait_card_focus(&mut second, &chat);
    second.press("1");
    second.press("enter");
    second.wait_for("the agent's reply", |ui| {
        ui.agent_text(&chat) == "Red it is"
    });
    assert_eq!(
        fixture.provider.outcomes(),
        [PermissionOutcome::Answered {
            answers: vec![answer("question_0", &["Red"], None)]
        }]
    );
}

/// Claude Code's plan approval (`ExitPlanMode`), as claude-agent-acp asks it.
fn plan_approval() -> Step {
    let option = |id: &str, name: &str, kind| PermissionOption {
        id: id.into(),
        name: name.into(),
        kind,
    };
    Step::Permission(PermissionAsk {
        title: "Approve Plan".into(),
        tool_call: Some(ToolCallUpdate {
            id: ToolCallId("plan-1".into()),
            kind: Some(ToolKind::SwitchMode),
            content: Some(vec![ToolCallContent::Content {
                content: ContentBlock::text("## Plan\n\n1. Write `hello.txt`\n2. Run the tests"),
            }]),
            ..ToolCallUpdate::default()
        }),
        options: vec![
            option(
                "exit-plan-default",
                "Yes, manually approve edits",
                PermissionOptionKind::AllowOnce,
            ),
            option(
                "exit-plan-auto",
                "Yes, and auto-accept edits",
                PermissionOptionKind::AllowAlways,
            ),
            option(
                "reject",
                "No, keep planning",
                PermissionOptionKind::RejectOnce,
            ),
        ],
        questions: Vec::new(),
    })
}

/// The orchestrator's card (ADR 0057, #991): the daemon asks in the chat
/// (`SessionManager::ask`) with the worktree as the subject, the new
/// agent's title, and its prompt collapsed to four lines.
#[test]
fn a_card_the_daemon_asks_with_shows_its_title_text_and_prompt() {
    use coqo_agents::model::PermissionDetail;
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Plan the release");
    turns_ended(&mut ui, &chat);
    let session = ui.listed()[0].id.clone();
    let option = |id: &str, name: &str, kind| PermissionOption {
        id: id.into(),
        name: name.into(),
        kind,
    };
    let ask = PermissionAsk {
        title: "Start an agent in coqo · parser-split".into(),
        tool_call: None,
        options: vec![
            option("allow_once", "Allow once", PermissionOptionKind::AllowOnce),
            option(
                "allow_always",
                "Allow for this chat",
                PermissionOptionKind::AllowAlways,
            ),
            option("reject_once", "Deny", PermissionOptionKind::RejectOnce),
        ],
        questions: Vec::new(),
    };
    let prompt: Vec<String> = (1..=6).map(|i| format!("{i}. Move part {i}")).collect();
    let detail = PermissionDetail {
        subject: Some("coqo · parser-split".into()),
        text: Some("Split the parser".into()),
        body: Some(prompt.join("\n")),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let manager = fixture.daemon.manager.clone();
    fixture.daemon._runtime.spawn(async move {
        let outcome = manager.ask(&session, ask, Some(detail)).await;
        tx.send(outcome.unwrap()).unwrap();
    });
    ui.wait_for("the card", |ui| pending(ui, &chat).is_some());
    let ix = pending(&mut ui, &chat).unwrap();
    ui.wait_for("the needs-permission dot", |ui| {
        ui.listed()[0].state == AgentState::NeedsPermission
    });
    let collapsed = ui.frame(|window, _| {
        for id in [
            "chat-permission-subject",
            "chat-permission-text",
            "chat-permission-body-more",
        ] {
            assert!(window.try_find((id, ix)).is_some(), "{id}");
        }
        window
            .find(("chat-permission-body", ix))
            .bounds()
            .size
            .height
    });
    ui.frame(|window, cx| window.click(("chat-permission-body-more", ix), cx));
    ui.wait_for("the whole prompt", |ui| {
        ui.frame(|window, _| {
            window
                .find(("chat-permission-body", ix))
                .bounds()
                .size
                .height
                > collapsed
        })
    });
    let button = format!("chat-permission-{ix}-allow_always");
    ui.frame(|window, cx| window.click(name(&button), cx));
    ui.wait_for("the answer", |ui| pending(ui, &chat).is_none());
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)).unwrap(),
        selected("allow_always")
    );
    assert!(
        fixture.provider.outcomes().is_empty(),
        "the agent wasn't asked"
    );
}

/// The daemon's note about a child (ADR 0057, "The daemon wakes the
/// parent") shows as a system row, not the user's words: the child's state
/// dot, its title as a link that opens its chat, and what happened.
#[test]
fn a_note_about_a_child_is_a_system_row_that_opens_the_childs_chat() {
    use coqo_agents::model::{ChildNote, CreateSessionParams, PromptSource, SessionId};
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Plan the release");
    turns_ended(&mut ui, &chat);
    let parent = ui.listed()[0].clone();

    let (tx, rx) = std::sync::mpsc::channel();
    let manager = fixture.daemon.manager.clone();
    fixture.daemon._runtime.spawn(async move {
        let child = manager
            .create(CreateSessionParams {
                provider: "fake".into(),
                cwd: parent.cwd.clone(),
                workspace: parent.workspace.clone(),
                title: Some("Split the parser".into()),
                mode: None,
                from: None,
                parent: Some(parent.id.clone()),
            })
            .await
            .unwrap();
        let note = ChildNote {
            session: child.id.clone(),
            title: "Split the parser".into(),
            place: "coqo · parser-split".into(),
            state: AgentState::Done,
            text: "is done: 4 of 4 criteria met.".into(),
        };
        manager
            .prompt_from(
                &parent.id,
                vec![ContentBlock::text(note.prompt())],
                Some(PromptSource::Child { notes: vec![note] }),
            )
            .await
            .unwrap();
        tx.send(child.id).unwrap();
    });
    let child: SessionId = rx.recv_timeout(TIMEOUT).unwrap();
    ui.wait_for("the note", |ui| {
        ui.entries(&chat)
            .iter()
            .any(|e| matches!(e, Entry::ChildNote(_)))
    });
    turns_ended(&mut ui, &chat);
    let ix = ui.entry_index(&chat, |e| matches!(e, Entry::ChildNote(_)));
    let users = ui
        .entries(&chat)
        .iter()
        .filter(|e| matches!(e, Entry::User { .. }))
        .count();
    assert_eq!(users, 1, "only the user's own prompt is a bubble");
    ui.wait_for("the child is known", |ui| {
        ui.cx.read(|cx| {
            crate::activity::AgentActivity::global(cx)
                .is_some_and(|a| a.read(cx).info(&child).is_some())
        })
    });
    ui.frame(|window, _| {
        for id in [
            "chat-child-note",
            "chat-child-note-link",
            "chat-child-note-text",
        ] {
            assert!(window.try_find((id, ix)).is_some(), "{id}");
        }
    });

    ui.frame(|window, cx| window.click(("chat-child-note-link", ix), cx));
    ui.wait_for("the child's chat", |ui| {
        ui.shown_chat().as_deref() == Some(child.0.as_str())
    });
}

#[test]
fn a_plan_approval_shows_the_plan_and_is_answered_like_a_permission() {
    let provider = ScriptedProvider::new().turn([
        plan_approval(),
        chunk("Still planning"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Plan it");
    ui.wait_for("the plan card", |ui| pending(ui, &chat).is_some());
    let ix = pending(&mut ui, &chat).unwrap();
    ui.wait_for("the needs-permission dot", |ui| {
        ui.listed()[0].state == AgentState::NeedsPermission
    });
    ui.frame(|window, _| {
        assert!(
            window.try_find(("chat-permission-plan", ix)).is_some(),
            "the plan is shown"
        );
        assert!(window.try_find(("chat-agent-question", ix)).is_none());
    });
    ui.wait_for("the focus on the card", |ui| {
        let chat = chat.clone();
        ui.frame(|window, cx| chat.read(cx).permission_focused(window))
    });
    ui.press("escape");
    ui.wait_for("the agent going on", |ui| {
        ui.agent_text(&chat) == "Still planning"
    });
    assert_eq!(fixture.provider.outcomes(), [selected("reject")]);
}

/// The session menu's Walkthrough (#1152): a pick is the session's own
/// choice, stored in the daemon.
#[test]
fn the_session_menu_sets_the_chats_own_walkthrough_mode() {
    use coqo_protocol::methods::walkthroughs::WalkthroughMode;
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let _chat = ui.new_chat();
    ui.wait_for("the session menu", |ui| ui.shows("chat-session"));
    // The setting's default shows until the chat chooses.
    assert_eq!(ui.listed()[0].walkthrough_mode, None);
    ui.frame(|window, cx| window.click("chat-session", cx));
    ui.frame(|window, cx| window.click("chat-menu-item-walkthrough", cx));
    for mode in ["always", "auto", "never"] {
        assert!(
            ui.shows(&format!("chat-walkthrough-option-{mode}")),
            "{mode}"
        );
    }
    ui.frame(|window, cx| window.click(name("chat-walkthrough-option-always"), cx));
    ui.wait_for("the choice in the daemon", |ui| {
        ui.listed()[0].walkthrough_mode == Some(WalkthroughMode::Always)
    });
    assert!(!ui.shows("chat-menu"));
    // The skeleton mode is its own choice.
    assert_eq!(ui.listed()[0].skeleton_mode, None);
}

/// The "Skeleton" chip (#280): a pick is the session's own choice, stored
/// in the daemon, and `always` starts a fresh chat in the agent's plan mode.
#[test]
fn the_skeleton_chip_sets_the_chats_own_mode() {
    use coqo_protocol::methods::skeletons::SkeletonMode;
    let fixture = Fixture::new(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let _chat = ui.new_chat();
    ui.wait_for("the session menu", |ui| ui.shows("chat-session"));
    // The setting's default shows until the chat chooses.
    assert_eq!(ui.listed()[0].skeleton_mode, None);
    ui.frame(|window, cx| window.click("chat-session", cx));
    ui.frame(|window, cx| window.click("chat-menu-item-skeleton", cx));
    for mode in ["always", "auto", "never"] {
        assert!(ui.shows(&format!("chat-skeleton-option-{mode}")), "{mode}");
    }
    ui.frame(|window, cx| window.click(name("chat-skeleton-option-never"), cx));
    ui.wait_for("the choice in the daemon", |ui| {
        ui.listed()[0].skeleton_mode == Some(SkeletonMode::Never)
    });
    assert!(!ui.shows("chat-menu"));
    assert!(
        !fixture
            .provider
            .calls()
            .iter()
            .any(|c| matches!(c, Call::SetMode(_)))
    );

    // Always, before the first prompt: the agent goes to plan mode.
    ui.frame(|window, cx| window.click("chat-session", cx));
    ui.frame(|window, cx| window.click("chat-menu-item-skeleton", cx));
    ui.frame(|window, cx| window.click(name("chat-skeleton-option-always"), cx));
    ui.wait_for("plan mode", |ui| {
        ui.listed()[0].skeleton_mode == Some(SkeletonMode::Always)
            && fixture
                .provider
                .calls()
                .contains(&Call::SetMode("plan".into()))
    });
}

#[test]
fn a_submenu_closes_on_escape_before_the_menu_and_stays_inside_the_window() {
    use coqo_ui::gpui::{px, size};
    let provider = ScriptedProvider::new().on_start([
        AgentUpdate::Modes(test_modes()),
        AgentUpdate::ConfigOptions(test_config_options()),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let _chat = ui.new_chat();
    ui.wait_for("the model chip", |ui| ui.shows("chat-config"));

    // Escape closes the submenu first, then the menu.
    ui.frame(|window, cx| window.click("chat-config", cx));
    ui.press("enter");
    assert!(ui.shows("chat-submenu"));
    ui.press("escape");
    assert!(!ui.shows("chat-submenu"));
    assert!(ui.shows("chat-menu"));
    ui.press("escape");
    assert!(!ui.shows("chat-menu"));

    // Whatever the width, the submenu fits in the window: on the right of
    // the menu, or flipped to its left.
    for width in [1440., 900., 700.] {
        ui.frame(|window, _| window.resize(size(px(width), px(900.))));
        ui.cx.run_until_parked();
        ui.frame(|window, cx| window.click("chat-config", cx));
        ui.frame(|window, cx| window.click("chat-menu-item-model", cx));
        let (menu, sub) = ui.frame(|window, _| {
            (
                window.find("chat-menu").bounds(),
                window.find("chat-submenu").bounds(),
            )
        });
        assert!(
            sub.left() >= px(0.) && sub.right() <= px(width),
            "at {width}: {sub:?}"
        );
        assert!(
            sub.right() <= menu.left() || sub.left() >= menu.right(),
            "at {width}: the submenu doesn't cover the menu: {sub:?} {menu:?}"
        );
        ui.frame(|window, cx| window.click("chat-config", cx));
    }
}

/// A path of `n` characters with no space in it.
fn long_path(n: usize) -> String {
    let mut path = String::new();
    let mut i = 0;
    while path.len() < n {
        path.push_str(&format!("/segment{i}"));
        i += 1;
    }
    path.truncate(n);
    path
}

#[test]
fn long_unbroken_text_stays_inside_the_chat_width() {
    use coqo_ui::gpui::{ScrollDelta, point, px, size};
    let path = long_path(300);
    let blob = "x".repeat(300);
    let text = format!("See {path} and `{path}` and https://example.com{blob}");
    let provider = ScriptedProvider::new().turn([
        Step::Update(AgentUpdate::ToolCall(ToolCall {
            id: ToolCallId("t1".into()),
            title: format!("Read {path}"),
            name: None,
            kind: ToolKind::Read,
            status: ToolCallStatus::Completed,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: None,
            raw_output: None,
            ..Default::default()
        })),
        chunk(&text),
        run("t2", &format!("cat {path}")),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, &format!("Look at {path}"));
    ui.wait_for("the permission card", |ui| pending(ui, &chat).is_some());
    let tool = ui.entry_index(&chat, |e| matches!(e, Entry::Tool(_)));
    let agent = ui.entry_index(&chat, |e| matches!(e, Entry::Agent { .. }));
    let user = ui.entry_index(&chat, |e| matches!(e, Entry::User { .. }));
    let ask = pending(&mut ui, &chat).unwrap();
    for width in [900., 700., 560.] {
        ui.frame(|window, _| window.resize(size(px(width), px(900.))));
        ui.cx.run_until_parked();
        // The transcript is a virtual list: look at its top, then its end.
        for (dy, rows) in [
            (
                5000.,
                vec![
                    ("the prompt", "chat-user", user),
                    ("the tool call", "chat-tool", tool),
                    ("the agent text", "chat-agent", agent),
                ],
            ),
            (
                -5000.,
                vec![
                    ("the permission card", "chat-permission", ask),
                    ("the command", "chat-permission-command", ask),
                    ("the permission's subject", "chat-permission-subject", ask),
                ],
            ),
        ] {
            ui.frame(|window, cx| {
                window.scroll(
                    "chat-transcript",
                    ScrollDelta::Pixels(point(px(0.), px(dy))),
                    cx,
                )
            });
            ui.cx.run_until_parked();
            let composer = ui.frame(|window, _| window.find("chat-composer").bounds());
            for (what, id, ix) in rows {
                let b = ui.frame(|window, _| window.find((id, ix)).bounds());
                // Wrapped rather than run on: 300 characters take lines.
                if matches!(id, "chat-agent" | "chat-permission-command") {
                    assert!(
                        b.size.height > px(60.),
                        "{what} did not wrap at {width}: {b:?}"
                    );
                }
                assert!(
                    b.left() >= composer.left() - px(1.) && b.right() <= composer.right() + px(1.),
                    "{what} leaves the chat at {width}: {b:?} in {composer:?}"
                );
            }
        }
    }
}

// ---- images (#745) ------------------------------------------------------------

fn takes_images() -> ProviderCapabilities {
    ProviderCapabilities {
        resume: true,
        modes: true,
        images: true,
        embedded_context: true,
        terminal: false,
        terminal_start: false,
    }
}

/// A `width`×`height` PNG.
fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

impl Ui {
    /// Drop `paths` on the element `target` as the OS does: enter, move,
    /// submit.
    fn drop_files(&mut self, target: &str, paths: Vec<PathBuf>) {
        use coqo_ui::gpui::{ExternalPaths, FileDropEvent, PlatformInput};
        let target = name(target);
        let position = self.frame(|window, _| window.find(target).bounds().center());
        let events = [
            FileDropEvent::Entered {
                position,
                paths: ExternalPaths(paths.into_iter().collect()),
            },
            FileDropEvent::Pending { position },
            FileDropEvent::Submit { position },
        ];
        for event in events {
            self.frame(|window, cx| {
                window.dispatch_event(PlatformInput::FileDrop(event), cx);
            });
        }
        self.cx.run_until_parked();
    }
}

fn decoded(block: &ContentBlock) -> (String, image::DynamicImage) {
    use base64::Engine as _;
    let ContentBlock::Image {
        mime_type, data, ..
    } = block
    else {
        panic!("not an image: {block:?}");
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    (mime_type.clone(), image::load_from_memory(&bytes).unwrap())
}

#[test]
fn a_dropped_image_is_downscaled_sent_first_and_shown_as_a_thumbnail() {
    let fixture = Fixture::new(ScriptedProvider::new().capabilities(takes_images()));
    let shot = fixture.project.join("shot.png");
    std::fs::write(&shot, png(3136, 1000)).unwrap();
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();

    // An image and a source file, dropped together.
    let main = PathBuf::from(fixture.path("src/main.rs"));
    ui.drop_files("chat-tab", vec![shot, main]);
    ui.wait_for("the image chip", |ui| {
        ui.frame(|window, _| window.try_find(("chat-image", 1u64)).is_some())
    });
    assert!(
        ui.composer_text(&chat).trim_end().ends_with("main.rs"),
        "the other file is mentioned: {:?}",
        ui.composer_text(&chat)
    );

    ui.type_text(&chat, "what's wrong here?");
    ui.press("enter");
    ui.wait_for("the prompt", |_| !prompts(&fixture.provider).is_empty());
    let sent = &prompts(&fixture.provider)[0];
    let (mime, image) = decoded(&sent[0]);
    assert_eq!(mime, "image/png");
    assert_eq!((image.width(), image.height()), (1568, 500), "downscaled");
    assert!(
        matches!(&sent[1], ContentBlock::Text { text } if text.ends_with("what's wrong here?"))
    );
    assert!(ui.cx.read(|cx| chat.read(cx).pending_images().is_empty()));

    // The transcript keeps a reference, and its thumbnail comes from the
    // daemon.
    ui.wait_for("the prompt in the transcript", |ui| {
        ui.entries(&chat)
            .iter()
            .any(|e| matches!(e, Entry::User { content } if content[0].image_hash().is_some()))
    });
    ui.wait_for("the thumbnail", |ui| {
        ui.cx.read(|cx| chat.read(cx).ready_thumbs() == 1)
    });
    let user = ui.entry_index(&chat, |e| matches!(e, Entry::User { .. }));
    ui.frame(|window, _| assert!(window.try_find(("chat-sent-image", user * 1000)).is_some()));

    // Up recalls the prompt with its image; sent again, the agent gets the
    // bytes once more.
    ui.wait_for("the turn's end", |ui| !running(ui, &chat));
    ui.press("up");
    let recalled = ui.cx.read(|cx| chat.read(cx).pending_images());
    assert_eq!(recalled.len(), 1);
    assert!(recalled[0].image_hash().is_some());
    ui.press("enter");
    ui.wait_for("the second prompt", |_| {
        prompts(&fixture.provider).len() == 2
    });
    let (_, again) = decoded(&prompts(&fixture.provider)[1][0]);
    assert_eq!((again.width(), again.height()), (1568, 500));
}

#[test]
fn an_agent_without_image_support_gets_no_image() {
    let fixture = Fixture::new(ScriptedProvider::new());
    let shot = fixture.project.join("shot.png");
    std::fs::write(&shot, png(10, 10)).unwrap();
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.drop_files("chat-tab", vec![shot]);
    let error = ui.cx.read(|cx| chat.read(cx).error().map(str::to_owned));
    assert!(
        error
            .as_deref()
            .is_some_and(|e| e.ends_with("doesn't take images")),
        "{error:?}"
    );
    assert!(ui.cx.read(|cx| chat.read(cx).pending_images().is_empty()));
}

#[test]
fn a_pasted_image_is_attached() {
    use coqo_ui::gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
    let fixture = Fixture::new(ScriptedProvider::new().capabilities(takes_images()));
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    let item = ClipboardItem {
        entries: vec![ClipboardEntry::Image(Image::from_bytes(
            ImageFormat::Png,
            png(20, 10),
        ))],
    };
    ui.cx.update(|cx| cx.write_to_clipboard(item));
    ui.type_text(&chat, "");
    ui.frame(|window, cx| {
        window.dispatch_action(Box::new(coqo_ui::gpui::component::input::Paste), cx)
    });
    ui.wait_for("the pasted image", |ui| {
        ui.cx.read(|cx| chat.read(cx).pending_images().len() == 1)
    });
    assert_eq!(ui.composer_text(&chat), "", "nothing was pasted as text");
    ui.press("enter");
    ui.wait_for("the prompt", |_| !prompts(&fixture.provider).is_empty());
    let sent = &prompts(&fixture.provider)[0];
    assert_eq!(sent.len(), 1, "an image alone is a prompt");
    let (_, image) = decoded(&sent[0]);
    assert_eq!((image.width(), image.height()), (20, 10));
}

// ---- mentions from the file tree (#748) -----------------------------------------

impl Ui {
    /// The index of the file tree row named `name`, waiting for it.
    fn tree_row(&mut self, name: &str) -> usize {
        let find = |ui: &mut Self| {
            ui.frame(|_, _| ());
            ui.cx.read(|cx| {
                let tree = ui
                    .shell
                    .read(cx)
                    .sidebar_pane("files")?
                    .downcast::<crate::files::tree::FileTree>()
                    .ok()?;
                tree.read(cx)
                    .rows()
                    .iter()
                    .position(|r| r.name.as_ref() == name)
            })
        };
        self.wait_for(&format!("the tree row {name}"), |ui| find(ui).is_some());
        find(self).unwrap()
    }
}

#[test]
fn a_file_or_folder_dragged_from_the_tree_is_mentioned() {
    let fixture = Fixture::new(ScriptedProvider::new().capabilities(no_embedding()));
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();

    // A folder, then (expanded) a file in it.
    let src = ui.tree_row("src");
    ui.frame(|window, cx| window.drag_to(("file-row", src), "chat-composer", cx));
    ui.cx.run_until_parked();
    assert_eq!(ui.composer_text(&chat), "@src ");
    ui.frame(|window, cx| window.click(("file-row", src), cx));
    let main = ui.tree_row("main.rs");
    ui.frame(|window, cx| window.drag_to(("file-row", main), "chat-transcript", cx));
    ui.cx.run_until_parked();
    assert_eq!(ui.composer_text(&chat), "@src @src/main.rs ");
    let composer = ui.cx.read(|cx| chat.read(cx).composer().clone());
    assert_eq!(ui.cx.read(|cx| composer.read(cx).mentions(cx)).len(), 2);

    ui.type_text(&chat, "compare");
    ui.press("enter");
    ui.wait_for("the prompt", |_| !prompts(&fixture.provider).is_empty());
    let sent = &prompts(&fixture.provider)[0];
    let links: Vec<_> = sent
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ResourceLink { uri, name, .. } => Some((uri.clone(), name.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        links,
        [
            (format!("file://{}", fixture.path("src")), "src".to_owned()),
            (
                format!("file://{}", fixture.path("src/main.rs")),
                "main.rs".to_owned()
            ),
        ]
    );
}

/// Renders the team card (a parent that started three agents in two
/// projects), the "Started by" line of a child, and the agents overview
/// with the children nested (and one group folded away) as
/// `coqo-team-<appearance>.png`, `coqo-started-by-<appearance>.png` and
/// `coqo-agents-nested-<appearance>.png` in `$COQO_SHOT_DIR` (default: the
/// system temp dir). Needs a GPU:
/// `cargo test -p coqo -- --ignored team_screenshots`.
#[test]
#[ignore = "needs a GPU; run manually"]
fn team_screenshots() {
    // The team card is in the session panel: shown.
    let _panel = crate::chat::tab::PanelShownByDefault::new();
    use coqo_agents::model::{
        AcceptanceCriterion, AgentStatus, CriterionAuthor, CriterionStatus, SessionId,
    };
    use coqo_protocol::methods::workspace::{
        ProjectInfo, RootId, WorkspaceId, WorkspaceInfo, WorkspaceRoot,
    };
    use coqo_ui::test::render_offscreen;

    use crate::{
        activity::AgentActivity, agents::view::AgentsTab, branches::WorkspaceBranches,
        workspace::KnownWorkspaces,
    };

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let now = crate::alerts::now_ms();
    let minute = 60_000;
    let ws = |id: &str, name: &str, project: &str| WorkspaceInfo {
        id: WorkspaceId(id.into()),
        name: name.into(),
        roots: vec![WorkspaceRoot {
            id: RootId(0),
            path: format!("/home/you/code/{name}"),
            name: name.into(),
        }],
        created_at: 1,
        last_opened_at: 1,
        open: true,
        project: Some(ProjectInfo {
            id: format!("/home/you/code/{project}/.git"),
            name: project.into(),
            main_worktree: Some(format!("/home/you/code/{project}")),
        }),
        rail_position: None,
        home: false,
        color: None,
        icon: None,
    };
    let workspaces = vec![
        ws("ws-home", "Home", "home"),
        ws("ws-shop", "shop-checkout-bump", "shop"),
        ws("ws-api", "api-version-bump", "api"),
        ws("ws-docs", "docs-sweep", "docs"),
    ];
    let session =
        |id: &str, ws: &str, title: &str, state: AgentState, mins: i64, parent: Option<&str>| {
            SessionInfo {
                id: SessionId(id.into()),
                provider: "claude-acp".into(),
                workspace: Some(ws.into()),
                cwd: "/work".into(),
                title: Some(title.into()),
                state,
                state_reason: None,
                state_since: Some(now - mins * minute),
                status: None,
                criteria: Vec::new(),
                tool_use: Vec::new(),
                worktrees: Vec::new(),
                editor_tools: None,
                editor_tools_reason: None,
                terminal: None,
                skeleton_mode: None,
                walkthrough_mode: None,
                mode: Some("default".into()),
                closed: false,
                created_at: 1,
                updated_at: now - mins * minute,
                parent: parent.map(|p| SessionId(p.into())),
            }
        };
    let with_status = |mut i: SessionInfo, text: &str| {
        i.status = Some(AgentStatus {
            text: text.into(),
            state: None,
            progress: None,
            turn: Some(1),
            updated_at: i.updated_at,
        });
        i
    };
    let mut c1 = with_status(
        session(
            "c1",
            "ws-shop",
            "Bump the checkout version",
            AgentState::Working,
            12,
            Some("p1"),
        ),
        "Updating the changelog",
    );
    c1.criteria = (0..4)
        .map(|n| AcceptanceCriterion {
            id: format!("AC{n}"),
            text: format!("AC{n}"),
            status: if n < 2 {
                CriterionStatus::Met
            } else {
                CriterionStatus::Pending
            },
            evidence: Vec::new(),
            changed_by: CriterionAuthor::Agent,
            updated_at: 1,
        })
        .collect();
    let mut c2 = session(
        "c2",
        "ws-api",
        "Bump the API version",
        AgentState::NeedsInput,
        4,
        Some("p1"),
    );
    c2.state_reason = Some("which cache?".into());
    let c3 = with_status(
        session(
            "c3",
            "ws-shop",
            "Tag the release",
            AgentState::Done,
            30,
            Some("p1"),
        ),
        "Tagged v2.4.0",
    );
    let sessions = vec![
        session(
            "p1",
            "ws-home",
            "Release prep",
            AgentState::Working,
            40,
            None,
        ),
        c1.clone(),
        c2,
        c3,
        session("p2", "ws-home", "Docs sweep", AgentState::Working, 90, None),
        session(
            "d1",
            "ws-docs",
            "Fix the install page",
            AgentState::Done,
            80,
            Some("p2"),
        ),
        session(
            "d2",
            "ws-docs",
            "Fix the CLI reference",
            AgentState::Working,
            70,
            Some("p2"),
        ),
        session(
            "d3",
            "ws-docs",
            "Check the links",
            AgentState::Done,
            60,
            Some("p2"),
        ),
    ];
    let parent = sessions[0].clone();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for shot in ["team", "started-by", "agents-nested"] {
            let (workspaces, sessions, parent, c1) = (
                workspaces.clone(),
                sessions.clone(),
                parent.clone(),
                c1.clone(),
            );
            let image = render_offscreen(appearance, size(1440., 900.), move |window, cx| {
                workspace::init(None, cx);
                crate::shell::init(cx);
                let known = KnownWorkspaces::global(cx).unwrap();
                known.update(cx, |k, cx| k.set_for_tests(workspaces.clone(), cx));
                let activity = AgentActivity::global(cx).unwrap();
                activity.update(cx, |a, cx| a.set_for_tests(sessions.clone(), cx));
                let branches = WorkspaceBranches::global(cx);
                branches.update(cx, |b, cx| {
                    b.set_for_tests(
                        &WorkspaceId("ws-shop".into()),
                        Some("release/checkout-bump"),
                        cx,
                    );
                    b.set_for_tests(&WorkspaceId("ws-api".into()), Some("release/api-bump"), cx);
                });
                let store = Rc::new(MemoryLayoutStore::default());
                cx.new(|cx| {
                    let mut shell = Shell::new(store, DEFAULT_WORKSPACE, window, cx);
                    shell.workspaces().update(cx, |w, cx| {
                        w.set_current_for_tests(workspaces[1].clone(), cx)
                    });
                    if shot == "agents-nested" {
                        shell.show_agents(window, cx);
                        let dock = shell.dock().clone();
                        let tab = {
                            let dock = dock.read(cx);
                            dock.tree()
                                .tabs()
                                .into_iter()
                                .find_map(|t| dock.tab(t.id)?.downcast::<AgentsTab>())
                        };
                        if let Some(tab) = tab {
                            tab.update(cx, |tab, cx| tab.toggle_group(&SessionId("p2".into()), cx));
                        }
                        return shell;
                    }
                    let shown = if shot == "team" { parent } else { c1 };
                    let chat = cx.new(|cx| {
                        let mut chat = ChatTab::new(shown.id.clone(), window, cx);
                        chat.set_preview(shown, "Claude Code", cx);
                        chat
                    });
                    shell.dock().update(cx, |dock, cx| {
                        dock.open_tab(coqo_ui::dock::AnyTab::new(chat), window, cx);
                    });
                    shell
                })
            })
            .expect("offscreen render");
            let path = dir.join(format!("coqo-{shot}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}

// ---- continuing in the agent's CLI (#1081) ----------------------------------

/// Daemon terminals for agents' CLIs that run nothing: they record what
/// they were asked, and a closed one exits.
#[derive(Clone, Default)]
struct FakeCli {
    launched: Arc<std::sync::Mutex<Vec<coqo_agents::CliCommand>>>,
    exits: Arc<std::sync::Mutex<Vec<tokio::sync::oneshot::Sender<()>>>>,
    closed: Arc<std::sync::Mutex<Vec<u64>>>,
}

impl coqo_agents::CliTerminals for FakeCli {
    fn launch(
        &self,
        _session: &coqo_agents::model::SessionId,
        command: coqo_agents::CliCommand,
        _cwd: PathBuf,
        _size: Option<coqo_protocol::methods::terminal::TermSize>,
    ) -> Result<coqo_agents::CliRun, String> {
        self.launched.lock().unwrap().push(command);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.exits.lock().unwrap().push(tx);
        Ok(coqo_agents::CliRun {
            terminal: coqo_protocol::methods::terminal::TerminalId(41),
            exited: Box::pin(async move {
                let _ = rx.await;
            }),
        })
    }

    fn close(&self, terminal: coqo_protocol::methods::terminal::TerminalId) {
        self.closed.lock().unwrap().push(terminal.0);
        if let Some(tx) = self.exits.lock().unwrap().pop() {
            let _ = tx.send(());
        }
    }
}

fn notice(ui: &mut Ui, chat: &Entity<ChatTab>, text: &str) -> bool {
    ui.entries(chat)
        .iter()
        .any(|e| matches!(e, Entry::Notice { text: t, .. } if t == text))
}

/// The terminal button moves a chat to its agent's CLI, only between turns;
/// meanwhile a bar stands in for the composer, and "Back to chat" brings the
/// session back with what the CLI added.
#[test]
fn a_chat_continues_in_the_terminal_and_comes_back() {
    let gate = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().cli("/usr/bin/fake-cli").turn([
        chunk("working"),
        Step::Wait(Arc::clone(&gate)),
        Step::Stop(StopReason::EndTurn),
    ]);
    provider.set_cursor(Some("m1"));
    provider.on_import(
        "m1",
        [
            AgentUpdate::UserMessageChunk(ContentBlock::text("typed in the cli")),
            AgentUpdate::AgentMessageChunk(ContentBlock::text("answered in the cli")),
        ],
    );
    let fixture = Fixture::new(provider);
    let cli = FakeCli::default();
    fixture
        .daemon
        .manager
        .set_cli_terminals(Arc::new(cli.clone()) as Arc<dyn coqo_agents::CliTerminals>);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.wait_for("the terminal button", |ui| ui.shows("chat-terminal"));
    // Nothing to continue before the agent has answered.
    assert!(
        ui.cx
            .read(|cx| chat.read(cx).terminal_blocked(cx))
            .is_some()
    );

    // Not while a turn runs.
    ui.send(&chat, "hi");
    ui.wait_for("the turn", |ui| running(ui, &chat));
    assert_eq!(
        ui.cx.read(|cx| chat.read(cx).terminal_blocked(cx)),
        Some("Continue in the terminal once the turn ends")
    );
    ui.click("chat-terminal");
    ui.cx.run_until_parked();
    assert!(cli.launched.lock().unwrap().is_empty());

    gate.notify_one();
    ui.wait_for("the end of the turn", |ui| !running(ui, &chat));
    ui.wait_for("the button to be usable", |ui| {
        ui.cx
            .read(|cx| chat.read(cx).terminal_blocked(cx))
            .is_none()
    });
    ui.click("chat-terminal");
    ui.wait_for("the bar in place of the composer", |ui| {
        ui.shows("chat-in-terminal")
    });
    assert!(!ui.shows("chat-composer"));
    assert!(ui.shows("chat-show-terminal"));
    let launched = cli.launched.lock().unwrap().clone();
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].args[0], "--resume");
    ui.wait_for("the transcript's note", |ui| {
        notice(ui, &chat, "Continued in the terminal")
    });

    ui.click("chat-back-to-chat");
    ui.wait_for("the composer back, with what the CLI added", |ui| {
        ui.shows("chat-composer") && notice(ui, &chat, "Back in the chat")
    });
    assert_eq!(*cli.closed.lock().unwrap(), [41]);
    assert!(ui.agent_text(&chat).ends_with("answered in the cli"));
    assert!(ui.entries(&chat).iter().any(|e| matches!(
        e,
        Entry::User { content } if *content == [ContentBlock::text("typed in the cli")]
    )));
}

/// A fixture whose agent's CLI can start a conversation (#1233), with
/// daemon terminals for it, and the UI on it.
fn cli_start_fixture(provider: ScriptedProvider) -> (Fixture, FakeCli) {
    let fixture = Fixture::new(provider.cli_start("/usr/bin/fake-cli"));
    let cli = FakeCli::default();
    fixture
        .daemon
        .manager
        .set_cli_terminals(Arc::new(cli.clone()) as Arc<dyn coqo_agents::CliTerminals>);
    (fixture, cli)
}

/// #1242: a chat started from another waits for its first answer before
/// the terminal icon works, even when the CLI can start a conversation: the
/// source's context goes with the first prompt, which the CLI never sees.
#[test]
fn a_chat_started_from_another_continues_in_the_terminal_after_its_first_answer() {
    let (fixture, cli) = cli_start_fixture(
        ScriptedProvider::new()
            .turn([chunk("Fixed"), Step::Stop(StopReason::EndTurn)])
            .turn([chunk("Forked"), Step::Stop(StopReason::EndTurn)]),
    );
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Fix the login test");
    ui.wait_for("the answer", |ui| {
        ui.agent_text(&chat) == "Fixed" && !running(ui, &chat)
    });
    let session = ui.cx.read(|cx| chat.read(cx).session().clone());
    ui.frame(|window, cx| {
        window.dispatch_action(
            Box::new(super::StartFromChat {
                session: session.0.clone(),
                through: None,
                prompt: None,
            }),
            cx,
        )
    });
    ui.wait_for("the new chat", |ui| ui.chats().len() == 2);
    let fork = ui.chats().into_iter().find(|c| c != &chat).unwrap();
    ui.wait_for("its notice", |ui| {
        matches!(ui.entries(&fork).first(), Some(Entry::Notice { .. }))
    });
    ui.wait_for("the terminal button", |ui| ui.shows("chat-terminal"));
    assert_eq!(
        ui.cx.read(|cx| fork.read(cx).terminal_blocked(cx)),
        Some("Continue in the terminal once the agent has answered")
    );
    ui.click("chat-terminal");
    ui.cx.run_until_parked();
    assert!(cli.launched.lock().unwrap().is_empty());
    assert!(ui.shows("chat-composer"));

    ui.send(&fork, "Go on");
    ui.wait_for("the fork's answer", |ui| {
        ui.agent_text(&fork) == "Forked" && !running(ui, &fork)
    });
    ui.wait_for("the button to be usable", |ui| {
        ui.cx
            .read(|cx| fork.read(cx).terminal_blocked(cx))
            .is_none()
    });
}

/// #1233: with a CLI that can start a conversation, a chat with no turn
/// continues in the terminal; back in the chat, what was said there is in
/// the transcript, and the next message goes on in that conversation.
#[test]
fn a_chat_with_no_turn_continues_in_the_terminal() {
    let (fixture, cli) = cli_start_fixture(ScriptedProvider::new());
    fixture.provider.on_import_all([
        AgentUpdate::UserMessageChunk(ContentBlock::text("typed in the cli")),
        AgentUpdate::AgentMessageChunk(ContentBlock::text("answered in the cli")),
    ]);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.wait_for("the terminal button, usable", |ui| {
        ui.shows("chat-terminal")
            && ui
                .cx
                .read(|cx| chat.read(cx).terminal_blocked(cx))
                .is_none()
    });
    ui.click("chat-terminal");
    ui.wait_for("the bar in place of the composer", |ui| {
        ui.shows("chat-in-terminal")
    });
    let launched = cli.launched.lock().unwrap().clone();
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].args, ["--session-id", "cli-1"]);

    ui.click("chat-back-to-chat");
    ui.wait_for("the composer back, with what was said in the CLI", |ui| {
        ui.shows("chat-composer") && notice(ui, &chat, "Back in the chat")
    });
    assert!(ui.entries(&chat).iter().any(|e| matches!(
        e,
        Entry::User { content } if *content == [ContentBlock::text("typed in the cli")]
    )));
    assert!(ui.agent_text(&chat).ends_with("answered in the cli"));

    ui.send(&chat, "and now?");
    ui.wait_for("the answer", |ui| ui.agent_text(&chat).ends_with("ok"));
    let calls = fixture.provider.calls();
    assert!(calls.contains(&Call::Import("*".into())), "{calls:?}");
    assert!(calls.contains(&Call::Prompt(vec![ContentBlock::text("and now?")])));
}

/// #1233: "New chats start in: Terminal" opens a chat the user starts in
/// the terminal, if its agent's CLI can start a conversation; "Chat", the
/// default, and an agent whose CLI can't, keep it in the chat.
#[test]
fn new_chats_start_where_the_settings_say() {
    for (setting, starts, in_terminal) in [
        (None, true, false),
        (Some("chat"), true, false),
        (Some("terminal"), true, true),
        (Some("terminal"), false, false),
    ] {
        let provider = ScriptedProvider::new();
        let (fixture, cli) = if starts {
            cli_start_fixture(provider)
        } else {
            let fixture = Fixture::new(provider.cli("/usr/bin/fake-cli"));
            let cli = FakeCli::default();
            fixture
                .daemon
                .manager
                .set_cli_terminals(Arc::new(cli.clone()) as Arc<dyn coqo_agents::CliTerminals>);
            (fixture, cli)
        };
        let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
        if let Some(setting) = setting {
            ui.cx.update(|cx| {
                crate::settings::set_local(cx, crate::settings::START_IN, setting);
            });
        }
        ui.new_chat();
        let case = format!("{setting:?}, CLI starts: {starts}");
        if in_terminal {
            ui.wait_for("the bar in place of the composer", |ui| {
                ui.shows("chat-in-terminal")
            });
            assert_eq!(cli.launched.lock().unwrap()[0].args[0], "--session-id");
        } else {
            ui.wait_for("the composer", |ui| ui.shows("chat-composer"));
            ui.cx.run_until_parked();
            assert!(cli.launched.lock().unwrap().is_empty(), "{case}");
            assert!(!ui.shows("chat-in-terminal"), "{case}");
        }
    }
}

/// #1233: the setting is for chats the user starts. An agent's child and a
/// session Coqo starts itself open in the chat.
#[test]
fn child_agents_and_coqos_own_sessions_stay_in_the_chat() {
    use coqo_agents::model::{CreateSessionParams, SessionId};
    let (fixture, cli) = cli_start_fixture(ScriptedProvider::new());
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    ui.cx
        .update(|cx| crate::settings::set_local(cx, crate::settings::START_IN, "terminal"));
    let project = fixture.project.display().to_string();
    let workspace = ui.cx.read(|cx| {
        Workspaces::global(cx)
            .and_then(|w| w.read(cx).current().map(|w| w.id.0.clone()))
            .unwrap()
    });
    let (tx, rx) = std::sync::mpsc::channel();
    let manager = fixture.daemon.manager.clone();
    fixture.daemon._runtime.spawn(async move {
        let params = |parent: Option<SessionId>| CreateSessionParams {
            provider: "fake".into(),
            cwd: project.clone(),
            workspace: Some(workspace.clone()),
            title: None,
            mode: None,
            from: None,
            parent,
        };
        let own = manager.create(params(None)).await.unwrap().id;
        let child = manager.create(params(Some(own.clone()))).await.unwrap().id;
        tx.send([own, child]).unwrap();
    });
    let sessions = rx.recv_timeout(TIMEOUT).unwrap();
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().downgrade());
    for session in sessions {
        ui.frame(|window, cx| crate::chat::open_session(dock.clone(), session, window, cx));
    }
    ui.wait_for("both chats", |ui| ui.chats().len() == 2);
    ui.cx.run_until_parked();
    assert!(cli.launched.lock().unwrap().is_empty());
    assert!(!ui.shows("chat-in-terminal"));
}

#[test]
fn the_toggle_hides_tool_calls_and_a_working_agent_breathes() {
    let never = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn([
        Step::Update(AgentUpdate::ToolCall(ToolCall {
            id: ToolCallId("t1".into()),
            title: "Read src/main.rs".into(),
            kind: ToolKind::Read,
            status: ToolCallStatus::Completed,
            ..Default::default()
        })),
        Step::Wait(never.clone()),
        Step::Stop(StopReason::EndTurn),
    ]);
    let fixture = Fixture::new(provider);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Look");
    ui.wait_for("the tool call", |ui| {
        ui.entries(&chat)
            .iter()
            .any(|e| matches!(e, Entry::Tool(_)))
    });
    let ix = ui.entry_index(&chat, |e| matches!(e, Entry::Tool(_)));
    ui.frame(|window, _| {
        assert!(window.try_find(("chat-tool", ix)).is_some());
        // The composer's top border breathes while the agent works (#1144),
        // on the composer's own outline, so it follows the rounded corners.
        let composer = window.find("chat-composer").bounds();
        let border = window.find("chat-working-border").bounds();
        assert_eq!(border, composer, "the pulse has the composer's outline");
    });
    ui.frame(|window, cx| window.click("chat-hide-tools", cx));
    ui.cx.run_until_parked();
    ui.frame(|window, _| assert!(window.try_find(("chat-tool", ix)).is_none()));
    never.notify_one();
    ui.wait_for("the end of the turn", |ui| !running(ui, &chat));
    assert!(
        !ui.shows("chat-working-border"),
        "the pulse shows only while the agent works"
    );
}

#[test]
fn the_summary_bar_counts_the_session_and_folds_the_panel() {
    use coqo_protocol::methods::agents::Usage;
    use coqo_ui::gpui::size;
    let provider = ScriptedProvider::new();
    let fixture = Fixture::new(provider);
    let main = fixture.path("src/main.rs");
    fixture.provider.push_turn([
        Step::Update(AgentUpdate::Usage(Usage {
            used_tokens: Some(48_000),
            context_size: Some(200_000),
            ..Default::default()
        })),
        Step::Update(AgentUpdate::Plan(vec![
            PlanEntry {
                content: "Say hi".into(),
                priority: Default::default(),
                status: PlanEntryStatus::Completed,
            },
            PlanEntry {
                content: "Test it".into(),
                priority: Default::default(),
                status: PlanEntryStatus::InProgress,
            },
        ])),
        Step::Update(AgentUpdate::ToolCall(ToolCall {
            id: ToolCallId("t1".into()),
            title: "Edit src/main.rs".into(),
            kind: ToolKind::Edit,
            status: ToolCallStatus::Completed,
            content: vec![ToolCallContent::Diff {
                path: main.clone(),
                old_text: Some("fn main() {}\n".into()),
                new_text: "fn main() {\n    println!(\"hi\");\n}\n".into(),
            }],
            ..Default::default()
        })),
        Step::Stop(StopReason::EndTurn),
    ]);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let chat = ui.new_chat();
    ui.send(&chat, "Print hi");
    ui.wait_for("the edit", |ui| {
        !running(ui, &chat) && ui.shows("chat-summary-changes") && ui.shows("chat-usage")
    });
    let summary = ui.cx.read(|cx| chat.read(cx).summary(cx));
    assert_eq!(summary.plan, Some((1, 2)));
    assert_eq!(summary.changes, Some((1, 3, 1)));
    assert_eq!(summary.criteria, None, "no criteria, no count");
    assert!(ui.shows("chat-summary-plan"));
    assert!(
        !ui.shows("chat-summary-criteria"),
        "nothing to show, left out"
    );

    // The panel starts closed in a workspace that has not chosen.
    let stored = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            Workspaces::global(cx)
                .unwrap()
                .read(cx)
                .state(super::tab::PANEL_OPEN)
                .cloned()
        })
    };
    assert_eq!(stored(&mut ui), None);
    assert!(!ui.cx.read(|cx| chat.read(cx).panel_open()));
    assert!(!ui.shows("chat-session-panel"), "closed by default");

    // One row across the top, above the transcript: the facts on the left,
    // Review diff and the panel button at the right end. The
    // meter is in the composer, not in the row. At a narrow tab the row
    // sheds the plan's bar, then its labels, and never wraps or clips.
    // (Tab widths: about 1130, 590 and 450 px.)
    for (w, h) in [(1440., 900.), (900., 600.), (760., 600.)] {
        ui.frame(|window, _| window.resize(size(px(w), px(h))));
        ui.cx.run_until_parked();
        ui.frame(|_, _| {});
        let width = ui.cx.read(|cx| chat.read(cx).summary_width());
        ui.frame(|window, _| {
            let bar = window.find("chat-summary").bounds();
            let transcript = window.find("chat-transcript").bounds();
            assert!(bar.size.height <= px(40.), "one row at {w}: {bar:?}");
            assert!(
                bar.bottom() <= transcript.top() + px(0.5),
                "above the transcript"
            );
            assert!(
                (bar.size.width / px(1.) - width).abs() <= 1.,
                "measured at {w}"
            );
            let mut right_of = bar.left();
            for id in [
                "chat-summary-plan",
                "chat-summary-changes",
                "chat-review-diff",
                "chat-panel-toggle",
            ] {
                let b = window.find(id).bounds();
                assert!(
                    b.top() >= bar.top()
                        && b.bottom() <= bar.bottom()
                        && b.left() >= right_of
                        && b.right() <= bar.right() - px(8.),
                    "{id} is not in line in the row at {w}: {b:?} in {bar:?}"
                );
                right_of = b.right();
            }
            let toggle = window.find("chat-panel-toggle").bounds();
            assert!(
                bar.right() - toggle.right() <= px(20.),
                "the panel button ends the row"
            );
            // The plan's bar is the first to go.
            assert_eq!(
                window.try_find("chat-summary-plan-bar").is_some(),
                width >= 700.,
                "plan bar at a {width} px row"
            );
            let composer = window.find("chat-composer").bounds();
            let send = window.find("chat-send").bounds();
            let usage = window.find("chat-usage").bounds();
            // The meter is in the composer's row, before the tool-calls
            // toggle, and not in the summary row (#1234).
            assert!(
                usage.top() >= composer.top() && usage.bottom() <= composer.bottom(),
                "the meter is in the composer at {w}: {usage:?}"
            );
            assert!(
                usage.top() >= bar.bottom() || usage.bottom() <= bar.top(),
                "the meter is not in the summary row at {w}"
            );
            if let Some(tools) = window.try_find("chat-hide-tools").map(|e| e.bounds()) {
                assert!(
                    usage.right() <= tools.left(),
                    "the meter is before the toggle"
                );
            }
            assert!(usage.right() <= send.left(), "the meter is before Send");
            for id in [
                "chat-provider",
                "chat-session",
                "chat-hide-tools",
                "chat-send",
            ] {
                let Some(b) = window.try_find(id).map(|e| e.bounds()) else {
                    continue;
                };
                assert!(
                    b.left() >= composer.left() && b.right() <= composer.right(),
                    "{id} leaves the composer at {w}: {b:?}"
                );
                assert!(
                    b.top() < send.bottom() && b.bottom() > send.top(),
                    "{id} is not on Send's row at {w}: {b:?}"
                );
            }
            let view = window.viewport_size();
            assert!(composer.right() <= view.width && composer.bottom() <= view.height);
        });
    }
    ui.frame(|window, _| window.resize(size(px(1440.), px(900.))));
    ui.cx.run_until_parked();

    // The right-hand button shows and hides the panel; the workspace keeps
    // the choice.
    ui.frame(|window, cx| window.click("chat-panel-toggle", cx));
    ui.cx.run_until_parked();
    assert!(ui.shows("chat-session-panel"), "shown");
    assert_eq!(
        stored(&mut ui),
        Some(coqo_ui::serde_json::Value::Bool(true))
    );
    ui.frame(|window, _| {
        let bar = window.find("chat-summary").bounds();
        let panel = window.find("chat-session-panel").bounds();
        assert!(
            bar.bottom() <= panel.top() + px(0.5),
            "the row is above the panel"
        );
    });
    ui.frame(|window, cx| window.click("chat-panel-toggle", cx));
    ui.cx.run_until_parked();
    assert!(!ui.shows("chat-session-panel"), "hidden");
    assert_eq!(
        stored(&mut ui),
        Some(coqo_ui::serde_json::Value::Bool(false))
    );
    // The transcript takes the room.
    ui.frame(|window, _| {
        let transcript = window.find("chat-transcript").bounds();
        let bar = window.find("chat-summary").bounds();
        assert!((transcript.right() - bar.right()).abs() <= px(1.));
    });
    // Plan opens the panel at the plan.
    ui.frame(|window, cx| window.click("chat-summary-plan", cx));
    ui.cx.run_until_parked();
    ui.frame(|_, _| {});
    assert!(ui.shows("chat-session-panel"), "open at the plan");
    ui.frame(|window, _| {
        let panel = window.find("chat-session-panel").bounds();
        let plan = window.find("chat-plan").bounds();
        assert!(
            plan.top() >= panel.top() && plan.top() < panel.bottom(),
            "the plan is in view: {plan:?} in {panel:?}"
        );
    });

    // Review diff opens the unstaged diff of the repository.
    ui.frame(|window, cx| window.click("chat-review-diff", cx));
    let ws = ui.cx.read(|cx| {
        Workspaces::global(cx)
            .unwrap()
            .read(cx)
            .current()
            .unwrap()
            .clone()
    });
    let key = crate::git::diff::key(&ws.id, ws.roots[0].id, false);
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    ui.wait_for("the diff tab", |ui| {
        ui.cx.read(|cx| {
            dock.read(cx)
                .find_tab(crate::git::diff::KIND, &key, cx)
                .is_some()
        })
    });
    assert!(
        ui.cx.read(|cx| chat.read(cx).panel_open()),
        "the button did not also fold the panel"
    );
}
