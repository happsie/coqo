// SPDX-License-Identifier: Apache-2.0

//! Agent chat (PLAN §7.3, design board 1): the `chat` tab kind and the
//! sidebar's CHATS list, over the daemon's `sessions/*` methods.
//!
//! - [`tab::ChatTab`]: one session, keyed by its id, so it is restored with
//!   the layout and reattaches to the daemon (`sessions/get`, then
//!   `sessions/updates` from seq 0, through a `Resumable`).
//! - [`list::ChatList`]: the current workspace's sessions for the sidebar,
//!   with a status dot each and the agent's status line ([`status_line`]):
//!   a view over the app's `AgentActivity`, plus the closed chats.
//! - The session panel opens with the session's state, the agent's status
//!   line (`set_status`) and its progress.
//! - [`NewChat`] (`Ctrl/Cmd+Shift+N`, and the **+** next to CHATS): a session
//!   in the open workspace with the first available provider.
//! - Titles come from the daemon (the first prompt, the agent's own title,
//!   or the user's). [`RenameChat`] (F2 in a chat, "Rename chat" in the
//!   palette), a double-click on the tab label or on the CHATS row renames
//!   the chat in place ([`rename`]).
//!
//! A permission request shows as a card with one button per option, Enter
//! and Esc for "allow once" and "deny", and "remember for this workspace",
//! which stores a rule in the daemon; the session panel lists the rules
//! (`tab::permission`).
//!
//! Coqo never signs anyone in: when a provider needs a login, the chat says
//! how to sign in to the agent's own tool ([`sign_in_help`], in the
//! provider's words when it gives some), with a button
//! that opens that tool in a terminal tab ([`RunInTerminal`]). A provider
//! that isn't set up (Claude Code without its ACP adapter, say) shows its
//! setup message under CHATS with its setup buttons; daemon-side ones run
//! through `agents/runAction`, only when pressed.
//!
//! The composer (`tab::composer`) has @-mentions of workspace files, the
//! session's slash commands and skills, the provider and mode dropdowns and
//! prompt history.

mod ansi;
pub mod diff;
pub mod list;
pub mod rename;
pub mod starting;
pub mod tab;
mod tool_text;
pub mod transcript;

use coqo_protocol::methods::{
    agents::{
        AgentState, CLAUDE_PROVIDER_ID, Close, Create, CreateSessionParams, Get, ProviderAction,
        ProviderActionRun, ProviderInfo, Providers, Reopen, RunAction, RunActionParams, SessionId,
        SessionInfo, SessionParams, StartFrom,
    },
    codes as app_codes,
    editor::{Position, Range},
    terminal::{SpawnParams, TerminalId},
};
use coqo_ui::keys;
use coqo_ui::{
    ActiveTokens as _, Rgb,
    dock::{AnyTab, Dock, TabId, register_tab_kind},
    gpui::{
        Action, Animation, AnimationExt as _, AnyElement, App, AppContext as _, ElementId, Entity,
        IntoElement as _, Styled as _, WeakEntity, Window, pulsating_between,
    },
    widgets::status_dot,
};

use crate::{
    daemon::Daemon,
    files::editor::{self, FileEditor},
    workspace::Workspaces,
};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derives spell their paths `gpui::…`.

/// The tab kind. Persisted; never change it.
pub const KIND: &str = "chat";

/// What the chat says when `provider` needs a login: how to sign in to the
/// agent's own tool, in the provider's words when its sign-in action has
/// some (agent-specific wording never lives here). Coqo never handles it.
pub fn sign_in_help(provider: Option<&ProviderInfo>) -> String {
    let how = provider
        .and_then(|p| p.status.as_ref()?.sign_in.as_ref()?.description.as_deref())
        .map(str::trim)
        .filter(|d| !d.is_empty());
    let mut help = "Sign in to the agent in its own tool.".to_owned();
    if let Some(how) = how {
        help.push(' ');
        help.push_str(how);
    }
    help.push_str(" Then send your message again. Coqo never sees or stores your login.");
    help
}

coqo_ui::gpui::actions!(
    chat,
    [
        /// Start a chat in the open workspace.
        NewChat,
        /// Stop the chat's running turn.
        CancelTurn,
        /// A chat tab now shows another session (a provider switch): save
        /// the layout, since the tab's key changed.
        SessionSwitched,
        /// Allow the focused permission request once (Enter).
        AllowPermission,
        /// Deny the focused permission request once (Esc).
        RejectPermission,
        /// Send the focused question card's answers (Enter).
        SendAnswers,
        /// Skip the focused question card's questions (Esc).
        SkipQuestions,
        /// Move to the question card's next option (Down).
        NextAnswer,
        /// Move to the question card's previous option (Up).
        PreviousAnswer,
        /// Pick or untick the option under the question card's cursor
        /// (Space).
        ToggleAnswer,
        /// Rename the focused chat in place, on its tab label.
        RenameChat,
        /// Start a new chat with the focused chat's whole transcript as
        /// context.
        ForkChat,
        /// Send the focused chat's last prompt again.
        RetryPrompt,
        /// Reopen the workspace's most recently closed chat.
        ReopenLastChat,
    ]
);

/// Start a chat from chat `session`'s transcript, through seq `through`
/// (all of it if absent), with `prompt` in its composer: "Start a new chat
/// with this context", and forks.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = chat, no_json)]
pub struct StartFromChat {
    pub session: String,
    pub through: Option<u64>,
    pub prompt: Option<String>,
}

/// Pick option `n` (1-based) of the question under the question card's
/// cursor (the digit keys).
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = chat, no_json)]
pub struct PickAnswer {
    pub n: usize,
}

/// Open a file a tool call names (absolute path)
/// in a file tab, at `line` (0-based) if given, selecting through line
/// `end` (0-based, inclusive) if given too (a walkthrough step's lines).
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = chat, no_json)]
pub struct OpenLocation {
    pub path: String,
    pub line: Option<u32>,
    pub end: Option<u32>,
}

/// Open daemon terminal `id`, where an agent's command runs (ACP
/// `terminal/*`, #185), in a terminal tab.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = chat, no_json)]
pub struct OpenTerminal {
    pub id: u64,
}

/// Close the tab of daemon terminal `id`, if one shows it (a chat that came
/// back from its agent's CLI, #1081).
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = chat, no_json)]
pub struct CloseTerminal {
    pub id: u64,
}

/// Send `prompt` to agent session `session` from outside its chat (the
/// walkthrough player's "Ask <agent> to explain it", #264): its chat tab is
/// opened (or shown) with the prompt in the composer, and sent unless a
/// turn is running there.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = chat, no_json)]
pub struct AskAgent {
    pub session: String,
    pub prompt: String,
}

/// Run a provider's sign-in program (such as `claude`, to `/login` there) in
/// a terminal tab in the workspace.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = chat, no_json)]
pub struct RunInTerminal {
    pub program: String,
    pub args: Vec<String>,
}

#[cfg(target_os = "macos")]
const NEW_CHAT_KEY: &str = "cmd-shift-n";
#[cfg(not(target_os = "macos"))]
const NEW_CHAT_KEY: &str = "ctrl-shift-n";

/// The chat actions every workbench window handles.
fn window_actions(
    el: coqo_ui::gpui::Stateful<coqo_ui::gpui::Div>,
    cx: &mut coqo_ui::gpui::Context<crate::shell::Shell>,
) -> coqo_ui::gpui::Stateful<coqo_ui::gpui::Div> {
    use coqo_ui::gpui::InteractiveElement as _;
    el.on_action(
        cx.listener(|shell, _: &NewChat, window, cx| {
            new_chat(shell.dock().downgrade(), window, cx)
        }),
    )
    .on_action(cx.listener(|shell, location: &OpenLocation, window, cx| {
        open_location(shell.dock().downgrade(), location, window, cx)
    }))
    .on_action(cx.listener(|shell, action: &RunInTerminal, window, cx| {
        run_in_terminal(shell.dock(), action, window, cx)
    }))
    .on_action(cx.listener(|shell, action: &OpenTerminal, window, cx| {
        open_terminal(shell.dock(), action, window, cx)
    }))
    .on_action(
        cx.listener(|shell, action: &CloseTerminal, _, cx| {
            close_terminal(shell.dock(), action, cx)
        }),
    )
    .on_action(cx.listener(|shell, action: &AskAgent, window, cx| {
        ask_agent(shell.dock(), action, window, cx)
    }))
    .on_action(cx.listener(|shell, action: &StartFromChat, window, cx| {
        start_from(shell.dock().downgrade(), action, window, cx)
    }))
    .on_action(cx.listener(|shell, _: &ReopenLastChat, window, cx| {
        reopen_last(shell.dock().downgrade(), window, cx)
    }))
}

/// Register the `chat` tab kind, the chat list and the keys. Call after the
/// daemon and workspaces are initialised.
pub fn init(cx: &mut App) {
    crate::shell::window_actions::register(cx, "chat", window_actions);
    crate::commands::register(
        cx,
        [
            crate::commands::Command::new("chat.new", "New chat", "Chat", NewChat)
                .key(NEW_CHAT_KEY),
            crate::commands::Command::new("chat.cancel_turn", "Stop the agent", "Chat", CancelTurn)
                .key("escape")
                .context("ChatTab"),
            crate::commands::Command::new("chat.rename", "Rename chat", "Chat", RenameChat)
                .key("f2")
                .context("ChatTab"),
            crate::commands::Command::new("chat.fork", "Fork chat", "Chat", ForkChat)
                .context("ChatTab"),
            crate::commands::Command::new(
                "chat.retry",
                "Retry the last prompt",
                "Chat",
                RetryPrompt,
            )
            .context("ChatTab"),
            crate::commands::Command::new(
                "chat.reopen",
                "Reopen closed chat",
                "Chat",
                ReopenLastChat,
            ),
        ],
    );
    cx.bind_keys([
        keys::binding("enter", AllowPermission, Some("ChatPermission")),
        keys::binding("escape", RejectPermission, Some("ChatPermission")),
        keys::binding("enter", SendAnswers, Some("ChatQuestion")),
        keys::binding("escape", SkipQuestions, Some("ChatQuestion")),
        keys::binding("down", NextAnswer, Some("ChatQuestion")),
        keys::binding("up", PreviousAnswer, Some("ChatQuestion")),
        keys::binding("space", ToggleAnswer, Some("ChatQuestion")),
        keys::binding("1", PickAnswer { n: 1 }, Some("ChatQuestion")),
        keys::binding("2", PickAnswer { n: 2 }, Some("ChatQuestion")),
        keys::binding("3", PickAnswer { n: 3 }, Some("ChatQuestion")),
        keys::binding("4", PickAnswer { n: 4 }, Some("ChatQuestion")),
        keys::binding("5", PickAnswer { n: 5 }, Some("ChatQuestion")),
        keys::binding("6", PickAnswer { n: 6 }, Some("ChatQuestion")),
        keys::binding("7", PickAnswer { n: 7 }, Some("ChatQuestion")),
        keys::binding("8", PickAnswer { n: 8 }, Some("ChatQuestion")),
        keys::binding("9", PickAnswer { n: 9 }, Some("ChatQuestion")),
    ]);
    register_tab_kind(cx, KIND, |state, window, cx| {
        tab::restore(state, window, cx).map(AnyTab::new)
    });
    starting::init(cx);
    if list::ChatList::global(cx).is_none() {
        list::init(cx);
    }
}

/// The colour of a state's list dot: sage only for a session that finished
/// its turn (the same dot the worktree and the rail show for it), a quiet
/// `text_subtle` for one that has not run, so sage tells which chat is done.
pub(crate) fn dot_color(state: AgentState, p: &coqo_ui::Palette) -> Rgb {
    match state {
        AgentState::Idle => p.text_subtle,
        other => state_color(other, p),
    }
}

/// An agent state's status dot: sage when done, a quiet grey when idle, sand
/// when it needs the user, rose on error, a pulsing blue while working.
pub fn agent_dot(state: AgentState, id: impl Into<ElementId>, cx: &App) -> AnyElement {
    let p = &cx.tokens().palette;
    let color = dot_color(state, p);
    let dot = status_dot(color, false).size(coqo_ui::gpui::px(7.));
    if state == AgentState::Working {
        dot.with_animation(
            id,
            Animation::new(std::time::Duration::from_millis(1200))
                .repeat()
                .with_easing(pulsating_between(0.35, 1.)),
            |dot, delta| dot.opacity(delta),
        )
        .into_any_element()
    } else {
        dot.into_any_element()
    }
}

/// A state's name, for labels: `Working`, `Needs input`, …
pub fn state_name(state: AgentState) -> &'static str {
    match state {
        AgentState::Idle => "Idle",
        AgentState::Working => "Working",
        AgentState::NeedsInput => "Needs input",
        AgentState::NeedsPermission => "Needs permission",
        AgentState::Blocked => "Blocked",
        AgentState::Error => "Error",
        AgentState::Done => "Done",
    }
}

/// What a session is doing in one line, for the chat list and the rail's
/// tooltip: the agent's status with its progress (`Running the tests · 2 of
/// 5`), else why it needs the user.
pub fn status_line(info: &SessionInfo) -> Option<String> {
    if let Some(status) = &info.status {
        return Some(match status.progress {
            Some(p) => format!("{} · {} of {}", status.text, p.current, p.total),
            None => status.text.clone(),
        });
    }
    info.state_reason
        .clone()
        .filter(|r| info.state.needs_attention() && !r.is_empty())
}

pub(crate) fn state_color(state: AgentState, p: &coqo_ui::Palette) -> Rgb {
    match state {
        AgentState::Idle | AgentState::Done => p.sage,
        AgentState::Working => p.blue,
        AgentState::NeedsInput | AgentState::NeedsPermission | AgentState::Blocked => p.sand,
        AgentState::Error => p.rose,
    }
}

/// The tab badge for a state that needs the user.
pub fn attention_label(state: AgentState, p: &coqo_ui::Palette) -> Option<(&'static str, Rgb)> {
    match state {
        AgentState::NeedsInput => Some(("needs input", p.sand)),
        AgentState::NeedsPermission => Some(("needs permission", p.sand)),
        AgentState::Blocked => Some(("blocked", p.sand)),
        AgentState::Error => Some(("error", p.rose)),
        _ => None,
    }
}

/// Open (or show) the chat tab of `session`.
pub fn open_session(dock: WeakEntity<Dock>, session: SessionId, window: &mut Window, cx: &mut App) {
    let Some(dock) = dock.upgrade() else { return };
    touch_recent(&session, window, cx);
    if let Some(id) = dock.read(cx).find_tab(KIND, &session.0, cx) {
        dock.update(cx, |dock, cx| dock.activate_tab(id, window, cx));
        return;
    }
    let tab = cx.new(|cx| tab::ChatTab::new(session, window, cx));
    dock.update(cx, |dock, cx| {
        dock.open_tab(AnyTab::new(tab), window, cx);
    });
}

/// The recently opened list (`Ctrl/Cmd+E`) learns the chat was opened, in
/// the session's workspace, else the window's.
fn touch_recent(session: &SessionId, window: &Window, cx: &mut App) {
    let workspace = list::ChatList::global(cx)
        .and_then(|l| l.read(cx).info(session).and_then(|i| i.workspace.clone()))
        .map(coqo_protocol::methods::workspace::WorkspaceId)
        .or_else(|| {
            Workspaces::for_window(window, cx)
                .and_then(|w| w.read(cx).current().map(|c| c.id.clone()))
        });
    if let Some(workspace) = workspace {
        crate::files::finder::RecentFiles::touch_chat(&workspace, &session.0, cx);
    }
}

/// Show the session's chat scrolled to its agent message `message` (the
/// seq of its first chunk): "Open in chat" on a finding's note (#345).
pub fn reveal_message(
    dock: &Entity<Dock>,
    session: SessionId,
    message: u64,
    window: &mut Window,
    cx: &mut App,
) {
    open_session(dock.downgrade(), session.clone(), window, cx);
    let tab = {
        let dock = dock.read(cx);
        dock.find_tab(KIND, &session.0, cx)
            .and_then(|id| dock.tab(id))
            .and_then(AnyTab::downcast::<tab::ChatTab>)
    };
    if let Some(tab) = tab {
        tab.update(cx, |t, cx| t.reveal_message(message, cx));
    }
}

/// [`AskAgent`]: show the session's chat and ask there.
pub fn ask_agent(dock: &Entity<Dock>, action: &AskAgent, window: &mut Window, cx: &mut App) {
    let session = SessionId(action.session.clone());
    open_session(dock.downgrade(), session.clone(), window, cx);
    let tab = {
        let dock = dock.read(cx);
        dock.find_tab(KIND, &session.0, cx)
            .and_then(|id| dock.tab(id))
            .and_then(AnyTab::downcast::<tab::ChatTab>)
    };
    if let Some(tab) = tab {
        let prompt = action.prompt.clone();
        tab.update(cx, |t, cx| t.ask_agent(prompt, window, cx));
    }
}

fn list_error(error: Option<String>, cx: &mut App) {
    if let Some(list) = list::ChatList::global(cx) {
        list.update(cx, |l, cx| l.set_error(error, cx));
    }
}

/// Why a new chat can't start, with what the user can do about it.
struct Problem {
    message: String,
    provider: String,
    actions: Vec<ProviderAction>,
}

impl From<String> for Problem {
    fn from(message: String) -> Self {
        Self {
            message,
            provider: String::new(),
            actions: Vec::new(),
        }
    }
}

fn list_problem(problem: Problem, cx: &mut App) {
    if let Some(list) = list::ChatList::global(cx) {
        list.update(cx, |l, cx| {
            l.set_problem(problem.message, problem.provider, problem.actions, cx)
        });
    }
}

/// The provider that sessions Coqo starts prefer (a new chat, an anchored
/// question, a review sent to a new chat, a commit-message draft): Claude
/// Code, until a default-agent setting replaces it (#642).
pub const PREFERRED_PROVIDER: &str = CLAUDE_PROVIDER_ID;

/// The provider such a session goes to: [`PREFERRED_PROVIDER`] when it is
/// available, otherwise the first available one.
pub fn preferred_provider(providers: &[ProviderInfo]) -> Option<&ProviderInfo> {
    providers
        .iter()
        .filter(|p| p.available)
        .find(|p| p.id == PREFERRED_PROVIDER)
        .or_else(|| providers.iter().find(|p| p.available))
}

/// Why no provider is available: the first one that reports what is
/// missing, with its setup actions.
fn unavailable(providers: &[ProviderInfo]) -> Problem {
    let Some((p, status)) = providers
        .iter()
        .find_map(|p| Some((p, p.status.as_ref().filter(|s| !s.ready)?)))
    else {
        return "No agent provider is installed yet".to_owned().into();
    };
    Problem {
        message: status
            .message
            .clone()
            .unwrap_or_else(|| format!("{} isn't set up yet", p.name)),
        provider: p.id.clone(),
        actions: status.actions.clone(),
    }
}

/// The provider's sign-in button, as a list action.
fn sign_in_actions(provider: &ProviderInfo) -> Vec<ProviderAction> {
    provider
        .status
        .as_ref()
        .and_then(|s| s.sign_in.clone())
        .into_iter()
        .collect()
}

/// Press a provider's setup button from the CHATS list: open a terminal, or
/// run the daemon action and then start the chat.
pub fn press_action(
    dock: WeakEntity<Dock>,
    provider: String,
    action: ProviderAction,
    window: &mut Window,
    cx: &mut App,
) {
    let (program, args) = match action.run {
        ProviderActionRun::Terminal { program, args } => (program, args),
        ProviderActionRun::Daemon => {
            run_daemon_action(dock, provider, action, window, cx);
            return;
        }
        // A row action of `agents/tools`, never a setup step: there is no
        // open chat to send it to before setup.
        ProviderActionRun::ChatCommand { .. } => return,
    };
    window.dispatch_action(Box::new(RunInTerminal { program, args }), cx);
}

fn run_daemon_action(
    dock: WeakEntity<Dock>,
    provider: String,
    action: ProviderAction,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
        list_error(Some("coqod isn't connected".into()), cx);
        return;
    };
    let run = daemon
        .read(cx)
        .request::<RunAction>(RunActionParams::setup(provider.clone(), action.id.clone()));
    list_error(Some(format!("{}…", action.label)), cx);
    window
        .spawn(cx, async move |cx| {
            let result = run.await;
            cx.update(|window, cx| match result {
                Ok(info) if info.available => {
                    list_error(None, cx);
                    new_chat(dock, window, cx);
                }
                Ok(info) => list_problem(unavailable(&[info]), cx),
                Err(e) => list_problem(
                    Problem {
                        message: format!("{} failed: {e}", action.label),
                        provider,
                        actions: vec![action],
                    },
                    cx,
                ),
            })
            .ok();
        })
        .detach();
}

/// Run `action`'s program in a terminal tab in the window's workspace.
pub fn run_in_terminal(
    dock: &Entity<Dock>,
    action: &RunInTerminal,
    window: &mut Window,
    cx: &mut App,
) {
    let cwd = Workspaces::for_window(window, cx)
        .or_else(|| Workspaces::global(cx))
        .and_then(|w| w.read(cx).current()?.roots.first().map(|r| r.path.clone()));
    let title = std::path::Path::new(&action.program)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    let params = SpawnParams {
        program: Some(action.program.clone()),
        args: action.args.clone(),
        cwd,
        title,
        ..SpawnParams::default()
    };
    crate::terminal::open_with(dock, params, window, cx);
}

/// Show terminal `action.id` in its tab, opening one if none shows it.
pub fn open_terminal(
    dock: &Entity<Dock>,
    action: &OpenTerminal,
    window: &mut Window,
    cx: &mut App,
) {
    let key = format!("terminal:{}", action.id);
    if let Some(id) = dock.read(cx).find_tab(crate::terminal::KIND, &key, cx) {
        dock.update(cx, |dock, cx| dock.activate_tab(id, window, cx));
        return;
    }
    let Some(tab) = crate::terminal::tab(TerminalId(action.id), cx) else {
        return;
    };
    dock.update(cx, |dock, cx| {
        dock.open_tab(tab, window, cx);
    });
}

/// Close the tab that shows terminal `action.id`, if one does.
pub fn close_terminal(dock: &Entity<Dock>, action: &CloseTerminal, cx: &mut App) {
    let key = format!("terminal:{}", action.id);
    if let Some(id) = dock.read(cx).find_tab(crate::terminal::KIND, &key, cx) {
        dock.update(cx, |dock, cx| dock.close_tab(id, cx));
    }
}

/// Start a chat in the open workspace with the [`preferred_provider`]
/// (Claude Code when it is available), and open its tab. The tab opens at
/// once, as a [`starting::StartingChat`] while the agent starts, and becomes
/// the chat. Failures close it and show under CHATS in the sidebar.
pub fn new_chat(dock: WeakEntity<Dock>, window: &mut Window, cx: &mut App) {
    let workspace = Workspaces::for_window(window, cx)
        .or_else(|| Workspaces::global(cx))
        .and_then(|w| w.read(cx).current().cloned());
    let Some((workspace, root)) =
        workspace.and_then(|w| w.roots.first().map(|r| (w.id.clone(), r.path.clone())))
    else {
        list_error(Some("Open a folder to start a chat".into()), cx);
        return;
    };
    let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
        list_error(Some("coqod isn't connected".into()), cx);
        return;
    };
    list_error(None, cx);
    let providers = daemon.read(cx).request::<Providers>(());
    let starting = open_starting(&dock, window, cx);
    let started_in = workspace.clone();
    window
        .spawn(cx, async move |cx| {
            let result = async {
                let providers = providers.await.map_err(|e| Problem::from(e.to_string()))?;
                let provider = preferred_provider(&providers)
                    .cloned()
                    .ok_or_else(|| unavailable(&providers))?;
                let create = cx
                    .update(|_, cx| {
                        daemon.read(cx).request::<Create>(CreateSessionParams {
                            provider: provider.id.clone(),
                            cwd: root,
                            workspace: Some(workspace.0),
                            title: None,
                            mode: None,
                            from: None,
                            parent: None,
                        })
                    })
                    .map_err(|e| Problem::from(e.to_string()))?;
                let info = create.await.map_err(|e| {
                    if e.code() == Some(app_codes::AUTH_REQUIRED) {
                        Problem {
                            message: format!(
                                "{} needs you to sign in. {}",
                                provider.name,
                                sign_in_help(Some(&provider))
                            ),
                            provider: provider.id.clone(),
                            actions: sign_in_actions(&provider),
                        }
                    } else {
                        format!("Couldn't start a chat: {e}").into()
                    }
                })?;
                Ok((info, provider))
            }
            .await;
            cx.update(|window, cx| match result {
                Ok((info, provider)) => {
                    let id = info.id.clone();
                    if let Some(list) = list::ChatList::global(cx) {
                        list.update(cx, |l, cx| l.upsert(info, cx));
                    }
                    show_started(&dock, starting, id.clone(), window, cx);
                    // Where the user's new chats start (#1233): only these,
                    // never a chat Coqo or an agent starts.
                    if crate::settings::get(cx).starts_in_terminal(Some(&started_in))
                        && let Some(tab) = chat_tab(&dock, &id, cx)
                    {
                        tab.update(cx, |t, cx| t.start_in_terminal(&provider, window, cx));
                    }
                }
                Err(problem) => {
                    close_starting(&dock, starting, cx);
                    list_problem(problem, cx);
                }
            })
            .ok();
        })
        .detach();
}

/// The placeholder tab [`new_chat`] shows while the agent starts.
type Starting = Option<(TabId, Entity<starting::StartingChat>)>;

fn open_starting(dock: &WeakEntity<Dock>, window: &mut Window, cx: &mut App) -> Starting {
    let dock = dock.upgrade()?;
    let tab = cx.new(starting::StartingChat::new);
    let id = dock.update(cx, |dock, cx| {
        dock.open_tab(AnyTab::new(tab.clone()), window, cx)
    });
    Some((id, tab))
}

/// Whether the dock still has the placeholder as `id` (the user may have
/// closed it).
fn still_starting(dock: &Dock, (id, tab): &(TabId, Entity<starting::StartingChat>)) -> bool {
    dock.tab(*id)
        .and_then(AnyTab::downcast::<starting::StartingChat>)
        .is_some_and(|t| t == *tab)
}

/// Put the started chat in the placeholder's place, shown and focused if the
/// placeholder was. A placeholder the user closed stays closed: the chat is
/// under CHATS.
fn show_started(
    dock: &WeakEntity<Dock>,
    starting: Starting,
    session: SessionId,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(dock) = dock.upgrade() else { return };
    let Some(starting) = starting else {
        open_session(dock.downgrade(), session, window, cx);
        return;
    };
    if !still_starting(dock.read(cx), &starting) {
        return;
    }
    let id = starting.0;
    if dock.read(cx).find_tab(KIND, &session.0, cx).is_some() {
        // Already open (another window's chat list, say): show that one.
        dock.update(cx, |dock, cx| dock.close_tab(id, cx));
        open_session(dock.downgrade(), session, window, cx);
        return;
    }
    let shown = dock.read(cx).active_tab() == Some(id);
    touch_recent(&session, window, cx);
    let tab = cx.new(|cx| tab::ChatTab::new(session, window, cx));
    dock.update(cx, |dock, cx| {
        dock.replace_tab(id, AnyTab::new(tab), cx);
        if shown {
            dock.activate_tab(id, window, cx);
        }
    });
}

fn close_starting(dock: &WeakEntity<Dock>, starting: Starting, cx: &mut App) {
    let (Some(dock), Some(starting)) = (dock.upgrade(), starting) else {
        return;
    };
    if still_starting(dock.read(cx), &starting) {
        dock.update(cx, |dock, cx| dock.close_tab(starting.0, cx));
    }
}

/// [`StartFromChat`]: create the chat (with the same provider, in the same
/// workspace) and show it, with the prompt in its composer.
pub fn start_from(
    dock: WeakEntity<Dock>,
    action: &StartFromChat,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
        list_error(Some("coqod isn't connected".into()), cx);
        return;
    };
    list_error(None, cx);
    let source = SessionId(action.session.clone());
    let (through, prompt) = (action.through, action.prompt.clone());
    let get = daemon.read(cx).request::<Get>(SessionParams {
        session: source.clone(),
    });
    window
        .spawn(cx, async move |cx| {
            let result = async {
                let info = get.await.map_err(|e| e.to_string())?.info;
                let create = cx
                    .update(|_, cx| {
                        daemon.read(cx).request::<Create>(CreateSessionParams {
                            provider: info.provider,
                            cwd: info.cwd,
                            workspace: info.workspace,
                            title: None,
                            mode: None,
                            from: Some(StartFrom {
                                session: source,
                                through,
                            }),
                            parent: None,
                        })
                    })
                    .map_err(|e| e.to_string())?;
                create.await.map_err(|e| e.to_string())
            }
            .await;
            cx.update(|window, cx| match result {
                Ok(info) => {
                    let id = info.id.clone();
                    if let Some(list) = list::ChatList::global(cx) {
                        list.update(cx, |l, cx| l.upsert(info, cx));
                    }
                    open_session(dock.clone(), id.clone(), window, cx);
                    if let Some(prompt) = prompt
                        && let Some(tab) = chat_tab(&dock, &id, cx)
                    {
                        tab.update(cx, |t, cx| t.set_draft(prompt, window, cx));
                    }
                }
                Err(e) => list_error(Some(format!("Couldn't start the chat: {e}")), cx),
            })
            .ok();
        })
        .detach();
}

/// Close chat `session` (`sessions/close`, cancelling a running turn), as
/// the chat list's × does (#883). The list hears it from `sessions/changes`
/// and moves the chat to HISTORY; an open tab stays, read only.
pub fn close_chat(session: SessionId, cx: &mut App) {
    let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
        list_error(Some("coqod isn't connected".into()), cx);
        return;
    };
    let close = daemon.read(cx).request::<Close>(SessionParams { session });
    cx.spawn(async move |cx| {
        if let Err(e) = close.await {
            cx.update(|cx| list_error(Some(format!("Couldn't close the chat: {e}")), cx));
        }
    })
    .detach();
}

/// Reopen closed chat `session` and show it.
pub fn reopen_chat(dock: WeakEntity<Dock>, session: SessionId, window: &mut Window, cx: &mut App) {
    let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
        list_error(Some("coqod isn't connected".into()), cx);
        return;
    };
    let reopen = daemon.read(cx).request::<Reopen>(SessionParams { session });
    window
        .spawn(cx, async move |cx| {
            let result = reopen.await;
            cx.update(|window, cx| match result {
                Ok(info) => {
                    let id = info.id.clone();
                    if let Some(list) = list::ChatList::global(cx) {
                        list.update(cx, |l, cx| l.upsert(info, cx));
                    }
                    open_session(dock, id, window, cx);
                }
                Err(e) => list_error(Some(format!("Couldn't reopen the chat: {e}")), cx),
            })
            .ok();
        })
        .detach();
}

/// [`ReopenLastChat`]: reopen the workspace's most recently closed chat.
pub fn reopen_last(dock: WeakEntity<Dock>, window: &mut Window, cx: &mut App) {
    let last =
        list::ChatList::global(cx).and_then(|l| l.read(cx).closed().first().map(|s| s.id.clone()));
    match last {
        Some(id) => reopen_chat(dock, id, window, cx),
        None => list_error(Some("No closed chat to reopen".into()), cx),
    }
}

/// The open chat tab of `session`.
fn chat_tab(
    dock: &WeakEntity<Dock>,
    session: &SessionId,
    cx: &App,
) -> Option<Entity<tab::ChatTab>> {
    let dock = dock.upgrade()?;
    let dock = dock.read(cx);
    dock.find_tab(KIND, &session.0, cx)
        .and_then(|id| dock.tab(id))
        .and_then(AnyTab::downcast::<tab::ChatTab>)
}

/// Open the file at an absolute `path` (from a tool call) in a file tab, if
/// it is inside one of the current workspace's roots.
pub fn open_location(
    dock: WeakEntity<Dock>,
    location: &OpenLocation,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(dock) = dock.upgrade() else { return };
    let workspaces = Workspaces::for_window(window, cx).or_else(|| Workspaces::global(cx));
    let Some(workspace) = workspaces
        .as_ref()
        .and_then(|w| w.read(cx).current().cloned())
    else {
        return;
    };
    let found = workspace.roots.iter().find_map(|root| {
        let rest = location.path.strip_prefix(root.path.as_str())?;
        let rel = rest.strip_prefix('/')?;
        (!rel.is_empty()).then(|| (root.id, rel.to_owned()))
    });
    let Some((root, path)) = found else {
        eprintln!("coqo: {} is outside the workspace", location.path);
        return;
    };
    let key = editor::key(&workspace.id, root, &path);
    crate::files::finder::RecentFiles::touch(&workspace.id, root, &path, cx);
    let file = match dock.read(cx).find_tab(editor::KIND, &key, cx) {
        Some(id) => {
            dock.update(cx, |dock, cx| dock.activate_tab(id, window, cx));
            dock.read(cx)
                .tab(id)
                .and_then(AnyTab::downcast::<FileEditor>)
        }
        None => {
            let id = workspace.id.clone();
            let tab = cx.new(|cx| FileEditor::new(id, root, path, window, cx));
            dock.update(cx, |dock, cx| {
                dock.open_tab(AnyTab::new(tab.clone()), window, cx);
            });
            Some(tab)
        }
    };
    if let (Some(file), Some(line)) = (file, location.line) {
        let at = Position::new(line, 0);
        let to = location
            .end
            .filter(|end| *end >= line)
            .map_or(at, |end| Position::new(end + 1, 0));
        file.update(cx, |file, cx| {
            file.reveal(Some(Range::new(at, to)), window, cx)
        });
    }
}

#[cfg(test)]
mod tests;
