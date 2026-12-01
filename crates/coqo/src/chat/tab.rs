// SPDX-License-Identifier: Apache-2.0

//! The chat tab (design board 1): a centred reading column with the
//! transcript in a virtual list and the composer below it, and the session
//! panel (state and the agent's status, the Coqo tools it used, plan,
//! acceptance criteria, changed files) on the right.
//!
//! The tab attaches with `sessions/get` (info, title, provider) and
//! `sessions/updates` from seq 0, so a restored tab replays the whole
//! transcript and then follows the live stream. After a daemon reconnect it
//! resubscribes from the last seq it applied; a `RESUME_GAP` starts over.
//!
//! The composer (mentions, slash commands, the provider and mode dropdowns,
//! prompt history) is in [`composer`]; permission cards, their keys and the
//! workspace's permission rules are in [`permission`]; the agent's own
//! questions (`AskUserQuestion`, forms) are in [`question`]; the acceptance
//! criteria card is in [`criteria`].

pub(crate) mod composer;
mod criteria;
mod findings;
mod permission;
mod question;
mod skeletons;
mod walkthroughs;

#[cfg(test)]
#[cfg(test)]
pub(crate) use walkthroughs::{coverage_label, published_label};

use std::collections::{HashMap, HashSet};

use coqo_protocol::{
    Sequenced, codes,
    methods::agents::{
        AgentState, AuthKind, Cancel, ContentBlock, EditorTools, Get, PermissionOptionKind,
        PermissionOutcome, PermissionRequest, PermissionRequestId, PlanEntryStatus,
        ProviderActionRun, ProviderInfo, Providers, RespondPermission, RespondPermissionParams,
        SessionId, SessionInfo, SessionParams, SessionSnapshot, SessionUpdate, ToolCallContent,
        ToolCallStatus, ToolGroup, ToolKind, ToolUse, Updates,
    },
    methods::{questions::ThreadPrompt, threads::ReviewLink},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::TabItem,
    gpui::{
        AnyElement, App, AppContext as _, Context, ElementId, Entity, FocusHandle, Focusable as _,
        FontWeight, Hsla, InteractiveElement as _, IntoElement, ListAlignment, ListState,
        ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
        Subscription, Task, Window, div, list, prelude::FluentBuilder as _, px, relative,
    },
    input::{PromptInput, PromptInputEvent},
    serde_json::{Value, json},
    text::markdown,
    widgets::{Icon, TestSupportExt as _, icon, primary, raised, section_label},
};

use super::{
    CancelTurn, ForkChat, KIND, OpenLocation, OpenTerminal, RenameChat, RetryPrompt, RunInTerminal,
    StartFromChat, agent_dot, attention_label,
    diff::{DiffLine, DiffPreview, LineKind, file_name},
    list::ChatList,
    rename::{self, Place},
    sign_in_help, state_color, state_name,
    transcript::{Entry, NoticeKind, ToolEntry, Transcript, block_text},
};
use crate::activity::AgentActivity;
use crate::daemon::{Daemon, DaemonError, DaemonEvent, EventStream};

/// Width of the reading column.
const COLUMN: f32 = 760.;
/// Lines of tool output shown when a tool call is expanded.
const MAX_OUTPUT_LINES: usize = 40;

/// Where a menu was painted and how wide the window is.
type MenuGeometry =
    std::rc::Rc<std::cell::Cell<Option<(coqo_ui::gpui::Bounds<coqo_ui::gpui::Pixels>, f32)>>>;

/// A chat session's tab.
pub struct ChatTab {
    session: SessionId,
    info: Option<SessionInfo>,
    provider_name: Option<String>,
    transcript: Transcript,
    list: ListState,
    composer: Entity<PromptInput>,
    /// Entries the user expanded (tool calls, thoughts).
    expanded: HashSet<usize>,
    /// The last failed request, shown above the composer.
    error: Option<String>,
    focus: FocusHandle,
    /// `agents/providers`, for the provider dropdown and capabilities.
    providers: Vec<ProviderInfo>,
    /// The composer's completion popover or open dropdown.
    popover: Option<composer::Popover>,
    /// Where the `@` or `/` word that was dismissed with Esc starts.
    dismissed: Option<usize>,
    /// Where the click that closed a dropdown was, so it doesn't reopen it.
    closed_by: Option<coqo_ui::gpui::Point<coqo_ui::gpui::Pixels>>,
    /// Scrolls a long dropdown (Claude offers a dozen models).
    menu_scroll: coqo_ui::gpui::ScrollHandle,
    /// Scrolls the open submenu.
    sub_scroll: coqo_ui::gpui::ScrollHandle,
    /// Where the open model or session menu was last painted, and the
    /// window's size: which side its submenu opens on.
    menu_geometry: MenuGeometry,
    /// The workspace's files, for @-mentions.
    files: composer::FileIndex,
    /// Mentioned files by URI, for embedding their contents.
    targets: HashMap<String, composer::Target>,
    /// Which earlier prompt the composer shows (index among the prompts).
    history: Option<usize>,
    /// A provider switch is creating the new session.
    switching: bool,
    /// Permission focus, "remember" ticks and the workspace's rules.
    permissions: permission::Permissions,
    /// The agent's own questions: what is filled in, and their focus.
    questions: question::QuestionCards,
    /// Findings in the agent's messages, pinned as notes (#345).
    findings: findings::Findings,
    /// The workspace's skeletons, for the skeleton cards (#420).
    skeletons: Option<Entity<crate::skeleton_status::WorkspaceSkeletons>>,
    _updates: Option<Task<()>>,
    _index: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ChatTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatTab")
            .field("session", &self.session)
            .field("head", &self.transcript.head)
            .finish_non_exhaustive()
    }
}

/// Recreate a saved chat tab.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<Entity<ChatTab>> {
    let session = SessionId(state.get("session")?.as_str()?.to_owned());
    Some(cx.new(|cx| ChatTab::new(session, window, cx)))
}

impl ChatTab {
    pub fn new(session: SessionId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        coqo_ui::dismiss::on_window_deactivated(cx, |this, cx| {
            if this.popover.is_some() {
                this.close_popover(false, cx);
            }
        });
        let composer = cx.new(|cx| {
            PromptInput::new(
                "Message the agent. @ to mention, / for commands and skills",
                2,
                8,
                window,
                cx,
            )
        });
        let list = ListState::new(0, ListAlignment::Top, px(600.));
        list.set_follow_mode(coqo_ui::gpui::FollowMode::Tail);
        let mut subscriptions = vec![cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &PromptInputEvent, window, cx| match event {
                PromptInputEvent::Submit => this.send(window, cx),
                PromptInputEvent::Cancel => this.on_composer_cancel(cx),
                PromptInputEvent::Changed => this.refresh_completion(cx),
                PromptInputEvent::Key(key) => this.on_composer_key(*key, window, cx),
            },
        )];
        let mut connected = false;
        if let Some(daemon) = Daemon::global(cx) {
            connected = daemon.read(cx).is_connected();
            subscriptions.push(cx.subscribe(&daemon, |this, _, event, cx| match event {
                DaemonEvent::Connected => this.attach(cx),
                DaemonEvent::Disconnected => this._updates = None,
            }));
        }
        if let Some(chats) = ChatList::global(cx) {
            subscriptions.push(cx.observe(&chats, |_, _, cx| cx.notify()));
        }
        let mut this = Self {
            session,
            info: None,
            provider_name: None,
            transcript: Transcript::default(),
            list,
            composer,
            expanded: HashSet::new(),
            error: None,
            focus: cx.focus_handle(),
            providers: Vec::new(),
            popover: None,
            dismissed: None,
            closed_by: None,
            menu_scroll: coqo_ui::gpui::ScrollHandle::new(),
            sub_scroll: coqo_ui::gpui::ScrollHandle::new(),
            menu_geometry: std::rc::Rc::default(),
            files: composer::FileIndex::default(),
            targets: HashMap::new(),
            history: None,
            switching: false,
            permissions: permission::Permissions::new(cx.focus_handle()),
            questions: question::QuestionCards::new(cx.focus_handle()),
            findings: findings::Findings::default(),
            skeletons: None,
            _updates: None,
            _index: None,
            _subscriptions: subscriptions,
        };
        if connected {
            this.attach(cx);
        }
        this
    }

    /// The session this tab shows.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn session(&self) -> &SessionId {
        &self.session
    }

    /// The folded transcript.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn transcript(&self) -> &Transcript {
        &self.transcript
    }

    /// The composer.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn composer(&self) -> &Entity<PromptInput> {
        &self.composer
    }

    /// Show `info` and a provider name without a daemon (screenshots).
    #[cfg(test)]
    pub fn set_preview(&mut self, info: SessionInfo, provider: &str, cx: &mut Context<Self>) {
        self.info = Some(info);
        self.provider_name = Some(provider.to_owned());
        cx.notify();
    }

    /// The providers the daemon offers.
    #[cfg(test)]
    pub fn providers(&self) -> &[ProviderInfo] {
        &self.providers
    }

    fn daemon(cx: &App) -> Option<Entity<Daemon>> {
        Daemon::global(cx).filter(|d| d.read(cx).is_connected())
    }

    fn params(&self) -> SessionParams {
        SessionParams {
            session: self.session.clone(),
        }
    }

    /// Fetch the session's info and follow its updates from the last seq
    /// applied (0 the first time: the whole transcript).
    fn attach(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let daemon = daemon.read(cx);
        let get = daemon.request::<Get>(self.params());
        let providers = daemon.request::<Providers>(());
        let updates = daemon.subscribe_since::<Updates>(self.params(), self.transcript.head);
        self._updates = Some(cx.spawn(async move |this, cx| {
            match get.await {
                Ok(snapshot) => {
                    this.update(cx, |this, cx| this.on_snapshot(snapshot, cx))
                        .ok();
                }
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(format!("Couldn't open this chat: {e}"));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            }
            if let Ok(providers) = providers.await {
                this.update(cx, |this, cx| {
                    let id = this.info.as_ref().map(|i| i.provider.clone());
                    this.provider_name = providers
                        .iter()
                        .find(|p| Some(&p.id) == id.as_ref())
                        .map(|p| p.name.clone());
                    this.providers = providers;
                    cx.notify();
                })
                .ok();
            }
            let mut stream = match updates.await {
                Ok(stream) => stream,
                Err(e) => {
                    this.update(cx, |this, cx| this.on_stream_error(e, cx)).ok();
                    return;
                }
            };
            while let Some(first) = stream.next().await {
                let (batch, failed) = drain(first, &mut stream);
                let alive = this
                    .update(cx, |this, cx| {
                        this.apply(batch, cx);
                        if let Some(e) = failed {
                            this.on_stream_error(e, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    fn on_snapshot(&mut self, snapshot: SessionSnapshot, cx: &mut Context<Self>) {
        if self.transcript.head == 0 {
            // Until the replay arrives, show what the daemon folded.
            let t = &mut self.transcript;
            t.state = snapshot.info.state;
            t.state_reason = snapshot.info.state_reason.clone();
            t.running = snapshot.running;
            t.closed = snapshot.info.closed;
            t.plan = snapshot.plan;
            t.modes = snapshot.modes;
            t.config_options = snapshot.config_options;
            t.usage = snapshot.usage;
            t.auth = snapshot.auth;
            t.commands = snapshot.available_commands;
        }
        self.info = Some(snapshot.info);
        self.follow_skeletons(cx);
        self.start_findings(snapshot.head, cx);
        self.ensure_rules(cx);
        cx.notify();
    }

    fn on_stream_error(&mut self, error: DaemonError, cx: &mut Context<Self>) {
        if error.code() == Some(codes::RESUME_GAP) {
            // The daemon can't replay from our seq: start over.
            self.transcript = Transcript::default();
            self.expanded.clear();
            self.list.reset(0);
            self.attach(cx);
        } else if !matches!(error, DaemonError::NotConnected) {
            self.error = Some(format!("Lost this chat's updates: {error}"));
        }
        cx.notify();
    }

    /// Apply updates and tell the list which rows changed.
    pub fn apply(&mut self, updates: Vec<(u64, SessionUpdate)>, cx: &mut Context<Self>) {
        self.note_permission_updates(&updates, cx);
        let before = self.transcript.entries.len();
        let changes = self.transcript.apply_all(updates);
        if changes.is_empty() {
            return;
        }
        self.jump_to_pending();
        self.jump_to_question();
        let after = self.transcript.entries.len();
        if after > before {
            self.list.splice(before..before, after - before);
        }
        for ix in changes.updated {
            self.list.remeasure_items(ix..ix + 1);
        }
        self.scan_findings(cx);
        self.reveal_pending();
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.transcript.running {
            return;
        }
        if let Some(daemon) = Self::daemon(cx) {
            let request = daemon.read(cx).request::<Cancel>(self.params());
            self.spawn_request(request, "Couldn't stop the turn", cx);
        }
    }

    /// Answer a permission request with one of its options; with its
    /// "remember for this workspace" ticked, the daemon also stores the
    /// request's suggested rule.
    pub fn respond(
        &mut self,
        request: PermissionRequestId,
        option: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(daemon) = Self::daemon(cx) {
            let remember = self.permissions.remember.contains(&request);
            let call = daemon
                .read(cx)
                .request::<RespondPermission>(RespondPermissionParams {
                    session: self.session.clone(),
                    request_id: request,
                    outcome: PermissionOutcome::Selected { option_id: option },
                    remember,
                });
            self.spawn_request(call, "Couldn't answer the permission request", cx);
            self.after_answer(request);
            cx.notify();
        }
    }

    fn spawn_request<T: 'static>(
        &mut self,
        request: impl Future<Output = Result<T, DaemonError>> + 'static,
        what: &'static str,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            if let Err(e) = request.await {
                this.update(cx, |this, cx| {
                    this.error = Some(format!("{what}: {e}"));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.expanded.remove(&ix) {
            self.expanded.insert(ix);
        }
        self.list.remeasure_items(ix..ix + 1);
        cx.notify();
    }

    fn is_closed(&self) -> bool {
        self.transcript.closed || self.info.as_ref().is_some_and(|i| i.closed)
    }

    /// The latest info: from the sidebar list or the app's agent activity
    /// (both kept current by `sessions/changes`), or the snapshot.
    fn latest_info<'a>(&'a self, cx: &'a App) -> Option<&'a SessionInfo> {
        ChatList::global(cx)
            .and_then(|l| l.read(cx).info(&self.session))
            .or_else(|| AgentActivity::global(cx).and_then(|a| a.read(cx).info(&self.session)))
            .or(self.info.as_ref())
    }

    /// The agent's status line with its progress, as the chat list shows it
    /// (see [`super::status_line`]).
    #[cfg(test)]
    pub fn status_line(&self, cx: &App) -> Option<String> {
        self.latest_info(cx).and_then(super::status_line)
    }

    /// The session panel's tool-use line ([`tool_use_label`]).
    #[cfg(test)]
    pub fn tool_use_line(&self, cx: &App) -> Option<String> {
        self.latest_info(cx)
            .and_then(|i| tool_use_label(&i.tool_use))
    }

    /// The session panel's editor tools line ([`editor_tools_label`]).
    #[cfg(test)]
    pub fn editor_tools_line(&self, cx: &App) -> Option<String> {
        self.latest_info(cx).and_then(editor_tools_label)
    }

    /// Why the session is in its state (`error`, `blocked`, `needs_input`).
    fn state_reason<'a>(&'a self, cx: &'a App) -> Option<&'a str> {
        if self.transcript.head > 0 {
            self.transcript.state_reason.as_deref()
        } else {
            self.latest_info(cx).and_then(|i| i.state_reason.as_deref())
        }
    }

    fn state(&self, cx: &App) -> AgentState {
        if self.transcript.head > 0 {
            self.transcript.state
        } else {
            self.latest_info(cx).map_or(AgentState::Idle, |i| i.state)
        }
    }

    fn provider_label(&self) -> String {
        self.provider_name
            .clone()
            .or_else(|| self.info.as_ref().map(|i| i.provider.clone()))
            .unwrap_or_else(|| "Agent".into())
    }

    fn relative<'a>(&self, path: &'a str) -> &'a str {
        self.info
            .as_ref()
            .and_then(|i| path.strip_prefix(i.cwd.as_str()))
            .map(|p| p.trim_start_matches('/'))
            .filter(|p| !p.is_empty())
            .unwrap_or(path)
    }
}

/// Collect a burst of events (a replay) into one batch. Stops at an error.
fn drain(
    first: Result<Sequenced<SessionUpdate>, DaemonError>,
    stream: &mut EventStream<Sequenced<SessionUpdate>>,
) -> (Vec<(u64, SessionUpdate)>, Option<DaemonError>) {
    let mut batch = Vec::new();
    let mut next = Some(first);
    while let Some(item) = next.take() {
        match item {
            Ok(Sequenced { seq, event }) => batch.push((seq, event)),
            Err(e) => return (batch, Some(e)),
        }
        if batch.len() < 512 {
            next = stream.try_next();
        }
    }
    (batch, None)
}

/// The review a user message sent from the diff view, if it is one (#95).
pub fn review_link(content: &[ContentBlock]) -> Option<ReviewLink> {
    content.iter().find_map(|b| match b {
        ContentBlock::ResourceLink { uri, .. } => ReviewLink::parse(uri),
        _ => None,
    })
}

/// Longest question shown in a thread message's summary, in characters.
const ASKED_CHARS: usize = 120;

/// "You asked about src/cart.rs:16–17: Why cap it?" (a follow-up: "Follow-up
/// on …"): the first line of the user's message, with "…" when there is more.
pub fn asked_summary(asked: &ThreadPrompt) -> String {
    let places: Vec<String> = asked
        .places
        .iter()
        .map(|place| match place.rsplit_once(':') {
            Some((path, lines)) => format!("{path}:{}", lines.replace('-', "–")),
            None => place.clone(),
        })
        .collect();
    let lead = if asked.first {
        "You asked about"
    } else {
        "Follow-up on"
    };
    let body = asked.body.trim();
    let line = body.lines().next().unwrap_or_default().trim();
    let mut first: String = line.chars().take(ASKED_CHARS).collect();
    if first.len() < body.len() {
        first.push('…');
    }
    format!("{lead} {}: {first}", places.join(", "))
}

/// The chat's title: the session's, or its first prompt, or "New chat".
pub fn title_of(info: Option<&SessionInfo>, transcript: &Transcript) -> SharedString {
    if let Some(title) = info
        .and_then(|i| i.title.as_deref())
        .filter(|t| !t.is_empty())
    {
        return title.to_owned().into();
    }
    let first = transcript.entries.iter().find_map(|e| match e {
        Entry::User { content } => content.iter().find_map(|b| match b {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        }),
        _ => None,
    });
    match first {
        Some(text) => {
            let line = text.lines().next().unwrap_or_default().trim();
            let mut title: String = line.chars().take(40).collect();
            if line.chars().count() > 40 {
                title.push('…');
            }
            title.into()
        }
        None => "New chat".into(),
    }
}

impl TabItem for ChatTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, cx: &App) -> SharedString {
        title_of(self.latest_info(cx), &self.transcript)
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::MessageCircle)
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(self.session.0.clone().into())
    }

    fn save(&self, _: &App) -> Value {
        json!({ "session": self.session.0 })
    }

    fn render_label(&self, selected: bool, window: &mut Window, cx: &App) -> Option<AnyElement> {
        let state = self.state(cx);
        let t = cx.tokens();
        let p = &t.palette;
        let attention = attention_label(state, p);
        let icon_color = match attention {
            Some((_, color)) => color.hsla(),
            None if selected => p.text.hsla(),
            None => p.text_muted.hsla(),
        };
        let field = ChatList::global(cx)
            .and_then(|l| l.read(cx).rename_field(&self.session, Place::Tab, window));
        let title = self.title(cx);
        let name = match field {
            Some(input) => rename::field(input, "chat-tab-rename", Some(220.), cx),
            None => {
                let (session, title) = (self.session.clone(), title.to_string());
                let composer = self.composer.read(cx).focus_handle(cx);
                div()
                    .id("chat-tab-title")
                    .test_support()
                    .child(title.clone())
                    .on_click(move |e, window, cx| {
                        // A double-click renames; the tab frame's click would
                        // take the focus to the composer.
                        if e.click_count() == 2 {
                            cx.stop_propagation();
                            let (id, title) = (session.clone(), title.clone());
                            let restore = Some(composer.clone());
                            rename::start(id, title, Place::Tab, restore, window, cx);
                        }
                    })
                    .into_any_element()
            }
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(icon(Icon::MessageCircle, px(14.), icon_color))
                .child(name)
                .children(attention.map(|(label, color)| {
                    div()
                        .id("chat-tab-badge")
                        .test_support()
                        .text_size(t.metrics.text_label)
                        .font_weight(FontWeight::NORMAL)
                        .text_color(color.hsla())
                        .child(label)
                }))
                .into_any_element(),
        )
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.composer.read(cx).focus_handle(cx))
    }
}

// ---- rendering ----------------------------------------------------------------

/// A row of the reading column, centred and at most [`COLUMN`] wide.
fn column(child: impl IntoElement) -> coqo_ui::gpui::Div {
    div()
        .w_full()
        .flex()
        .justify_center()
        .px(px(28.))
        .child(div().w_full().max_w(px(COLUMN)).child(child))
}

fn kind_icon(kind: ToolKind) -> Icon {
    match kind {
        ToolKind::Read => Icon::Eye,
        ToolKind::Edit => Icon::FilePen,
        ToolKind::Delete => Icon::Trash,
        ToolKind::Move => Icon::ArrowRightLeft,
        ToolKind::Search => Icon::Search,
        ToolKind::Execute => Icon::Terminal,
        ToolKind::Think => Icon::Brain,
        ToolKind::Fetch => Icon::Globe,
        ToolKind::SwitchMode => Icon::Settings,
        ToolKind::Other => Icon::Wrench,
    }
}

/// Order of permission buttons: allow before reject, once before always.
fn option_rank(kind: PermissionOptionKind) -> u8 {
    match kind {
        PermissionOptionKind::AllowOnce => 0,
        PermissionOptionKind::AllowAlways => 1,
        PermissionOptionKind::RejectOnce => 2,
        PermissionOptionKind::RejectAlways => 3,
    }
}

fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 10_000 {
        format!("{}k", n / 1000)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

impl ChatTab {
    fn render_entry(&mut self, ix: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self.transcript.entries.get(ix).cloned() else {
            return div().into_any_element();
        };
        let body = match entry {
            Entry::User { content } => match review_link(&content) {
                Some(link) => self.render_review(ix, &link, &content, cx),
                None => self.render_user(ix, &content, cx),
            },
            Entry::TurnStart { .. } => self.render_turn_start(ix, cx),
            Entry::Agent { text } => self.render_agent(ix, text, cx),
            Entry::Thought { text } => self.render_thought(ix, text, cx),
            Entry::Tool(tool) => self.render_tool(ix, &tool, cx),
            Entry::Permission {
                request, outcome, ..
            } if request.is_question() => {
                self.render_question_request(ix, &request, outcome.as_ref(), window, cx)
            }
            Entry::Permission {
                request,
                outcome,
                by_rule,
                ..
            } => {
                // A request a workspace rule answered leaves no trace in
                // the chat; the rule itself is listed in the session panel.
                if by_rule.is_some() {
                    return div().into_any_element();
                }
                self.render_permission(ix, &request, outcome.as_ref(), cx)
            }
            Entry::Notice { kind, text } => self.render_notice(ix, kind, text, cx),
            Entry::Question(question) => self.render_question(ix, &question, cx),
            Entry::Walkthrough(w) => self.render_walkthrough_card(ix, &w, cx),
            Entry::WalkthroughUpdated(w) => self.render_walkthrough_updated(ix, &w, cx),
            Entry::Skeleton(s) => self.render_skeleton_card(ix, &s, cx),
        };
        let top = if ix == 0 { px(18.) } else { px(0.) };
        column(body).pt(top).pb(px(14.)).into_any_element()
    }

    /// A review sent from the diff view (#95): "Review sent: N comments",
    /// a link back to the diff, and the message itself behind "Show".
    fn render_review(
        &self,
        ix: usize,
        link: &ReviewLink,
        content: &[ContentBlock],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let open = self.expanded.contains(&ix);
        let n = link.comments;
        let threads = link.threads.len();
        let place = match link.diff.as_deref() {
            Some(d) if d.ends_with(":index..worktree") => "unstaged changes",
            Some(d) if d.ends_with(":HEAD..index") => "staged changes",
            _ => "the diff",
        };
        let summary = format!(
            "{threads} {} · {place} · replies land in the threads",
            if threads == 1 { "thread" } else { "threads" }
        );
        let text: String = content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let opener = link
            .diff
            .clone()
            .map(|diff| crate::threads::OpenReviewDiff {
                workspace: link.workspace.0.clone(),
                diff,
                path: None,
            });
        let focus = self.focus.clone();
        div()
            .flex()
            .justify_end()
            .child(
                div()
                    .id(("chat-review", ix))
                    .test_support()
                    .w(px(COLUMN * 0.8))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .px(px(16.))
                    .py(px(14.))
                    .rounded(px(18.))
                    .bg(p.panel_raised.hsla())
                    .border_1()
                    .border_color(p.sage.alpha(0.35))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .size(px(26.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(9.))
                                    .bg(p.sage.alpha(0.18))
                                    .child(icon(Icon::MessageCircle, px(13.), p.sage.hsla())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text.hsla())
                                            .child(format!(
                                                "Review sent: {n} {}",
                                                if n == 1 { "comment" } else { "comments" }
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(m.text_sm)
                                            .text_color(p.text_muted.hsla())
                                            .child(summary),
                                    ),
                            )
                            .when_some(opener, |d, action| {
                                d.child(
                                    raised(div(), cx)
                                        .id(("chat-review-open", ix))
                                        .test_support()
                                        .px(px(12.))
                                        .py(px(6.))
                                        .rounded(px(9.))
                                        .text_size(m.text_sm)
                                        .cursor_pointer()
                                        .child("Open diff")
                                        .on_click(move |_, window, cx| {
                                            window.focus(&focus, cx);
                                            window.dispatch_action(Box::new(action.clone()), cx);
                                        }),
                                )
                            })
                            .child(
                                div()
                                    .id(("chat-review-show", ix))
                                    .test_support()
                                    .px(px(10.))
                                    .py(px(6.))
                                    .rounded(px(9.))
                                    .border_1()
                                    .border_color(p.border.hsla())
                                    .text_size(m.text_sm)
                                    .text_color(p.text_muted.hsla())
                                    .cursor_pointer()
                                    .child(if open { "Hide" } else { "Show" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.expanded.remove(&ix) {
                                            this.expanded.insert(ix);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(open, |d| {
                        d.child(
                            div()
                                .pt(px(4.))
                                .border_t_1()
                                .border_color(p.border.hsla())
                                .text_size(m.text_sm)
                                .child(markdown(("chat-review-md", ix), text)),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_user(
        &self,
        ix: usize,
        content: &[ContentBlock],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let mut text = String::new();
        let mut chips = Vec::new();
        for block in content {
            match block {
                ContentBlock::Text { text: s } => {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(s);
                }
                ContentBlock::ResourceLink { name, .. } => chips.push(format!("@{name}")),
                ContentBlock::Resource { uri, .. } => chips.push(format!("@{}", file_name(uri))),
                ContentBlock::Image { .. } => chips.push("image".into()),
            }
        }
        // "Fork from here": a new chat with the transcript before this
        // prompt, and the prompt in its composer to edit and send.
        let fork = self.transcript.before_prompt(ix).map(|through| {
            let (session, prompt) = (self.session.0.clone(), text.clone());
            div()
                .id(("chat-fork", ix))
                .test_support()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .py(px(2.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(m.text_label)
                .text_color(p.text_subtle.hsla())
                .opacity(0.)
                .group_hover("chat-user", |s| s.opacity(1.))
                .hover(|s| s.bg(p.surface.hsla()).text_color(p.text_muted.hsla()))
                .child(icon(Icon::GitBranch, px(11.), p.text_subtle.hsla()))
                .child("Fork from here")
                .on_click(move |_, window, cx| {
                    window.dispatch_action(
                        Box::new(StartFromChat {
                            session: session.clone(),
                            through: Some(through),
                            prompt: Some(prompt.clone()),
                        }),
                        cx,
                    );
                })
        });
        let asked = ThreadPrompt::parse(&text);
        let bubble =
            match &asked {
                Some(asked) => self.render_asked(ix, asked, &text, chips, cx),
                None => {
                    div()
                        .id(("chat-user", ix))
                        .test_support()
                        .max_w(px(COLUMN * 0.8))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .px(px(16.))
                        .py(px(12.))
                        .rounded_tl(px(18.))
                        .rounded_tr(px(18.))
                        .rounded_bl(px(18.))
                        .rounded_br(px(4.))
                        .bg(p.sage.alpha(0.16))
                        .line_height(px(21.))
                        .when(!chips.is_empty(), |d| {
                            d.child(div().flex().flex_wrap().gap_1().children(
                                chips.into_iter().map(|c| {
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(6.))
                                        .bg(p.sage.alpha(0.22))
                                        .font_family(m.font_mono.clone())
                                        .text_size(m.text_sm)
                                        .child(c)
                                }),
                            ))
                        })
                        .child(text)
                        .into_any_element()
                }
            };
        div()
            .group("chat-user")
            .flex()
            .flex_col()
            .items_end()
            .gap(px(4.))
            .child(bubble)
            .children(fork)
            .into_any_element()
    }

    /// A message of a thread the user started from the code (#229): "You
    /// asked about src/cart.rs:16–17: <the first line>…", and the whole
    /// prompt with the attached code behind Show (#248).
    fn render_asked(
        &self,
        ix: usize,
        asked: &ThreadPrompt,
        prompt: &str,
        chips: Vec<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let open = self.expanded.contains(&ix);
        div()
            .id(("chat-asked", ix))
            .test_support()
            .max_w(px(COLUMN * 0.8))
            .flex()
            .flex_col()
            .gap_2()
            .px(px(16.))
            .py(px(12.))
            .rounded_tl(px(18.))
            .rounded_tr(px(18.))
            .rounded_bl(px(18.))
            .rounded_br(px(4.))
            .bg(p.sage.alpha(0.16))
            .line_height(px(21.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(div().flex_none().pt(px(4.)).child(icon(
                        Icon::MessageCircle,
                        px(13.),
                        p.blue.hsla(),
                    )))
                    .child(
                        div()
                            .id(("chat-asked-summary", ix))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .child(asked_summary(asked)),
                    )
                    .child(
                        div()
                            .id(("chat-asked-show", ix))
                            .test_support()
                            .flex_none()
                            .px(px(10.))
                            .py(px(2.))
                            .rounded(px(9.))
                            .border_1()
                            .border_color(p.border.hsla())
                            .text_size(m.text_sm)
                            .text_color(p.text_muted.hsla())
                            .cursor_pointer()
                            .child(if open { "Hide" } else { "Show" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.expanded.remove(&ix) {
                                    this.expanded.insert(ix);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .id(("chat-asked-prompt", ix))
                        .test_support()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(p.border.hsla())
                        .text_size(m.text_sm)
                        .when(!chips.is_empty(), |d| {
                            d.child(div().flex().flex_wrap().gap_1().children(
                                chips.into_iter().map(|c| {
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(6.))
                                        .bg(p.sage.alpha(0.22))
                                        .font_family(m.font_mono.clone())
                                        .child(c)
                                }),
                            ))
                        })
                        .child(markdown(("chat-asked-md", ix), prompt.to_owned())),
                )
            })
            .into_any_element()
    }

    fn render_turn_start(&self, ix: usize, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let provider = self.provider_label();
        let letter: String = provider.chars().take(1).collect::<String>().to_uppercase();
        let mut line = provider;
        // The model the turn started with, else the one shown now.
        let model = match self.transcript.entries.get(ix) {
            Some(Entry::TurnStart {
                model: Some(model), ..
            }) => Some(model.clone()),
            _ => self.transcript.model_name(),
        };
        if let Some(model) = model {
            line.push_str(" · ");
            line.push_str(&model);
        }
        div()
            .id(("chat-turn", ix))
            .flex()
            .items_center()
            .gap_2()
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla())
            .child(
                div()
                    .size(px(22.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(p.sand.alpha(0.16))
                    .text_color(p.sand.hsla())
                    .text_size(m.text_label)
                    .font_weight(FontWeight::BOLD)
                    .child(letter),
            )
            .child(line)
            .into_any_element()
    }

    fn render_thought(&self, ix: usize, text: String, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let open = self.expanded.contains(&ix);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .id(("chat-thought", ix))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_size(m.text_sm)
                    .text_color(p.text_subtle.hsla())
                    .child(icon(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        px(12.),
                        p.text_subtle.hsla(),
                    ))
                    .child(icon(Icon::Brain, px(13.), p.text_subtle.hsla()))
                    .child("Thinking")
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx))),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .id(("chat-thought-body", ix))
                        .test_support()
                        .pl(px(18.))
                        .text_size(m.text_sm)
                        .text_color(p.text_muted.hsla())
                        .child(markdown(("chat-thought-md", ix), text)),
                )
            })
            .into_any_element()
    }

    fn render_tool(&self, ix: usize, tool: &ToolEntry, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let call = &tool.call;
        let open = self.expanded.contains(&ix);
        let (added, removed) = tool.counts();
        let title = tool_title(call);
        let status: AnyElement = match call.status {
            ToolCallStatus::Failed => div()
                .flex()
                .items_center()
                .gap_1()
                .text_color(p.rose.hsla())
                .child(icon(Icon::CircleX, px(12.), p.rose.hsla()))
                .child("failed")
                .into_any_element(),
            ToolCallStatus::InProgress => div()
                .flex()
                .items_center()
                .gap_1()
                .text_color(p.blue.hsla())
                .child(icon(Icon::LoaderCircle, px(12.), p.blue.hsla()))
                .child("running")
                .into_any_element(),
            _ if !tool.diffs.is_empty() => div()
                .flex()
                .gap_2()
                .child(div().text_color(p.green.hsla()).child(format!("+{added}")))
                .when(removed > 0, |d| {
                    d.child(div().text_color(p.rose.hsla()).child(format!("−{removed}")))
                })
                .into_any_element(),
            ToolCallStatus::Pending => div()
                .text_color(p.text_subtle.hsla())
                .child("pending")
                .into_any_element(),
            ToolCallStatus::Completed => {
                icon(Icon::Check, px(12.), p.sage.hsla()).into_any_element()
            }
        };
        let header = div()
            .id(("chat-tool", ix))
            .test_support()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px(px(14.))
            .py(px(9.))
            .cursor_pointer()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .child(icon(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        px(12.),
                        p.text_muted.hsla(),
                    ))
                    .child(icon(kind_icon(call.kind), px(13.), p.text_muted.hsla()))
                    .child(div().truncate().child(title)),
            )
            .child(status)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx)));

        let mut card = div()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(p.surface.hsla())
            .font_family(m.font_mono.clone())
            .text_size(px(12.))
            .child(header);
        // An agent's command in a daemon terminal: open it in a tab (shown
        // collapsed too, so a running command is one click away).
        let terminals: Vec<u64> = call
            .content
            .iter()
            .filter_map(|c| match c {
                ToolCallContent::Terminal { terminal_id } => terminal_id.parse().ok(),
                _ => None,
            })
            .collect();
        if !terminals.is_empty() {
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .px(px(14.))
                    .pb(px(9.))
                    .children(terminals.into_iter().enumerate().map(|(n, id)| {
                        let focus = self.focus.clone();
                        div()
                            .id(ElementId::Name(format!("chat-terminal-{ix}-{n}").into()))
                            .test_support()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(p.blue.hsla())
                            .cursor_pointer()
                            .child(icon(Icon::Terminal, px(12.), p.blue.hsla()))
                            .child("Open terminal")
                            .on_click(move |_, window, cx| {
                                window.focus(&focus, cx);
                                window.dispatch_action(Box::new(OpenTerminal { id }), cx);
                            })
                    })),
            );
        }
        if open {
            let mut body = div().flex().flex_col().gap_2().px(px(14.)).pb(px(10.));
            if !call.locations.is_empty() {
                body = body.child(div().flex().flex_wrap().gap_3().children(
                    call.locations.iter().enumerate().map(|(n, loc)| {
                        let label = match loc.line {
                            Some(line) => format!("{}:{line}", self.relative(&loc.path)),
                            None => self.relative(&loc.path).to_owned(),
                        };
                        let action = OpenLocation {
                            path: loc.path.clone(),
                            line: loc.line,
                            end: None,
                        };
                        let focus = self.focus.clone();
                        div()
                            .id(ElementId::Name(format!("chat-location-{ix}-{n}").into()))
                            .test_support()
                            .text_color(p.blue.hsla())
                            .cursor_pointer()
                            .child(label)
                            .on_click(move |_, window, cx| {
                                window.focus(&focus, cx);
                                window.dispatch_action(Box::new(action.clone()), cx);
                            })
                    }),
                ));
            }
            for diff in &tool.diffs {
                body = body.child(self.render_diff(diff, cx));
            }
            let output: Vec<String> = call
                .content
                .iter()
                .filter_map(|c| match c {
                    ToolCallContent::Content { content } => Some(block_text(content)),
                    ToolCallContent::Terminal { .. } | ToolCallContent::Diff { .. } => None,
                })
                .collect();
            if !output.is_empty() {
                let text = output.join("\n");
                let lines: Vec<&str> = text.lines().collect();
                let shown = lines
                    .iter()
                    .take(MAX_OUTPUT_LINES)
                    .copied()
                    .collect::<Vec<_>>()
                    .join("\n");
                body =
                    body.child(
                        div()
                            .p(px(10.))
                            .rounded(px(8.))
                            .bg(p.panel.hsla())
                            .text_color(p.text_muted.hsla())
                            .whitespace_normal()
                            .child(shown)
                            .when(lines.len() > MAX_OUTPUT_LINES, |d| {
                                d.child(div().pt_1().text_color(p.text_subtle.hsla()).child(
                                    format!("… {} more lines", lines.len() - MAX_OUTPUT_LINES),
                                ))
                            }),
                    );
            }
            card = card.child(body);
        }
        card.into_any_element()
    }

    fn render_diff(&self, diff: &DiffPreview, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let header = format!(
            "{}{}",
            self.relative(&diff.path),
            if diff.created { " (new)" } else { "" }
        );
        let line = |l: &DiffLine| {
            let (bg, fg, mark): (Option<Hsla>, Hsla, &str) = match l.kind {
                LineKind::Added => (Some(p.green.alpha(0.12)), p.text.hsla(), "+"),
                LineKind::Removed => (Some(p.rose.alpha(0.12)), p.text.hsla(), "−"),
                LineKind::Context => (None, p.text_muted.hsla(), " "),
                LineKind::Gap => (None, p.text_subtle.hsla(), "⋯"),
            };
            let mark_color = match l.kind {
                LineKind::Added => p.green.hsla(),
                LineKind::Removed => p.rose.hsla(),
                _ => p.text_subtle.hsla(),
            };
            div()
                .flex()
                .px(px(8.))
                .when_some(bg, |d, bg| d.bg(bg))
                .text_color(fg)
                .child(
                    div()
                        .w(px(16.))
                        .flex_none()
                        .text_color(mark_color)
                        .child(mark),
                )
                .child(div().whitespace_nowrap().child(l.text.clone()))
        };
        div()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(p.panel.hsla())
            .overflow_hidden()
            .py(px(4.))
            .child(
                div()
                    .px(px(8.))
                    .pb(px(4.))
                    .text_color(p.text_subtle.hsla())
                    .child(header),
            )
            .children(diff.lines.iter().map(line))
            .when(diff.truncated > 0, |d| {
                d.child(
                    div()
                        .px(px(8.))
                        .pt(px(4.))
                        .text_color(p.text_subtle.hsla())
                        .child(format!("… {} more lines", diff.truncated)),
                )
            })
            .into_any_element()
    }

    fn render_notice(&self, ix: usize, kind: NoticeKind, text: String, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let (glyph, color) = match kind {
            NoticeKind::Error => (Icon::CircleAlert, p.rose.hsla()),
            NoticeKind::Attention => (Icon::CircleAlert, p.sand.hsla()),
            NoticeKind::Stopped => (Icon::Square, p.text_subtle.hsla()),
            NoticeKind::Closed => (Icon::X, p.text_subtle.hsla()),
            NoticeKind::Info => (Icon::History, p.text_subtle.hsla()),
        };
        // A failed or stopped last turn can be sent again.
        let retry = (matches!(kind, NoticeKind::Error | NoticeKind::Stopped)
            && ix + 1 == self.transcript.entries.len()
            && self.transcript.can_retry())
        .then(|| {
            raised(div().px(px(8.)).py(px(2.)).rounded(px(7.)), cx)
                .id("chat-retry")
                .test_support()
                .flex()
                .items_center()
                .gap(px(4.))
                .cursor_pointer()
                .text_color(p.text_muted.hsla())
                .child(icon(Icon::RotateCw, px(11.), p.text_muted.hsla()))
                .child("Retry")
                .on_click(|_, window, cx| window.dispatch_action(Box::new(RetryPrompt), cx))
        });
        div()
            .id(("chat-notice", ix))
            .test_support()
            .flex()
            .items_start()
            .gap_2()
            .text_size(m.text_sm)
            .text_color(color)
            .child(div().pt(px(2.)).child(icon(glyph, px(13.), color)))
            .child(div().flex_1().child(text))
            .children(retry)
            .into_any_element()
    }

    /// A question or note the agent pinned to code: where, what, and the
    /// answer once given. A click shows it in the editor.
    fn render_question(
        &self,
        ix: usize,
        q: &coqo_protocol::methods::questions::Question,
        cx: &App,
    ) -> AnyElement {
        use coqo_protocol::methods::questions::QuestionStatus;

        use crate::questions::{self, OpenQuestion};

        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let color = questions::kind_color(q, cx);
        let place = questions::primary_anchor(q)
            .map(questions::location)
            .unwrap_or_default();
        let user = !q.author.is_agent();
        let verb = if user {
            "about"
        } else if q.kind.is_question() {
            "Asked about"
        } else {
            "Note on"
        };
        let title = q
            .body
            .trim()
            .lines()
            .next()
            .unwrap_or_default()
            .trim_start_matches('#')
            .trim()
            .to_owned();
        let (outcome, outcome_color) = match q.status {
            QuestionStatus::Open if user => ("Pinned to the code".to_owned(), p.blue),
            QuestionStatus::Dismissed if user => ("Resolved".to_owned(), p.text_subtle),
            QuestionStatus::Answered => (
                format!(
                    "Answered: {}",
                    questions::answer_text(q).unwrap_or_default()
                ),
                p.sage,
            ),
            QuestionStatus::Dismissed => ("Dismissed".to_owned(), p.text_subtle),
            QuestionStatus::Open if q.kind.is_question() => {
                ("Waiting for your answer".to_owned(), p.sand)
            }
            QuestionStatus::Open => ("Open".to_owned(), p.text_subtle),
        };
        let id = q.id.0;
        div()
            .id(("chat-question", ix))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(p.surface.hsla())
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                window.dispatch_action(Box::new(OpenQuestion { id }), cx)
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .text_size(m.text_sm)
                    .text_color(p.text_muted.hsla())
                    .child(icon(Icon::MarkerDiamond, px(9.), color.hsla()))
                    .child(
                        div()
                            .text_size(m.text_label)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color.hsla())
                            .child(questions::kind_label(q)),
                    )
                    .child(format!("{verb} "))
                    .child(
                        div()
                            .font_family(m.font_mono.clone())
                            .text_size(m.text_xs)
                            .child(place),
                    )
                    .child("·")
                    .child(
                        div()
                            .id(("chat-question-open", ix))
                            .test_support()
                            .text_color(p.blue.hsla())
                            .child("Open in editor"),
                    ),
            )
            .child(div().line_height(px(20.)).child(title))
            .child(
                div()
                    .text_size(m.text_sm)
                    .text_color(outcome_color.hsla())
                    .child(outcome),
            )
            .into_any_element()
    }

    fn render_banners(&self, cx: &App) -> Vec<AnyElement> {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let mut banners = Vec::new();
        let signed_out = self
            .transcript
            .auth
            .as_ref()
            .is_some_and(|a| a.kind == AuthKind::None);
        if self.transcript.sign_in.is_some() || signed_out {
            // The provider's own sign-in tool, in a terminal tab.
            let provider = self
                .info
                .as_ref()
                .and_then(|i| self.providers.iter().find(|p| p.id == i.provider));
            let help = sign_in_help(provider);
            let sign_in = provider
                .and_then(|p| p.status.as_ref()?.sign_in.clone())
                .and_then(|a| match a.run {
                    ProviderActionRun::Terminal { program, args } => {
                        Some((a.label, RunInTerminal { program, args }))
                    }
                    ProviderActionRun::Daemon => None,
                });
            let button = sign_in.map(|(label, action)| {
                primary(div().mt_1().px(px(10.)).py(px(4.)).rounded(px(8.)), cx)
                    .id("chat-sign-in-terminal")
                    .test_support()
                    .cursor_pointer()
                    .child(label)
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(Box::new(action.clone()), cx);
                    })
            });
            banners.push(
                div()
                    .id("chat-sign-in")
                    .test_support()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .px(px(16.))
                    .py(px(12.))
                    .rounded(px(14.))
                    .bg(p.sand.alpha(0.08))
                    .border_1()
                    .border_color(p.sand.alpha(0.3))
                    .text_size(m.text_sm)
                    .child(icon(Icon::LogIn, px(16.), p.sand.hsla()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div().font_weight(FontWeight::SEMIBOLD).child(format!(
                                    "{} needs you to sign in",
                                    self.provider_label()
                                )),
                            )
                            .child(div().text_color(p.text_muted.hsla()).child(help))
                            .children(button.map(|b| div().flex().child(b))),
                    )
                    .into_any_element(),
            );
        }
        if let Some(error) = &self.error {
            banners.push(
                div()
                    .id("chat-error")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(m.text_sm)
                    .text_color(p.rose.hsla())
                    .child(icon(Icon::CircleAlert, px(13.), p.rose.hsla()))
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        banners
    }

    /// The panel's first card: the state, the agent's status line (or why
    /// it waits) and its progress (the status's, else the plan's).
    fn render_status(&self, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let state = self.state(cx);
        let color = state_color(state, p);
        let status = self.latest_info(cx).and_then(|i| i.status.as_ref());
        let text = status
            .map(|s| s.text.clone())
            .or_else(|| self.state_reason(cx).map(str::to_owned))
            .filter(|t| !t.is_empty());
        let quiet = match state {
            AgentState::Idle => "Ready for a prompt",
            AgentState::Working => "Working on your prompt",
            AgentState::NeedsInput => "Waiting for your answer",
            AgentState::NeedsPermission => "Waiting for your permission",
            AgentState::Blocked => "Needs your help to go on",
            AgentState::Error => "The last turn failed",
            AgentState::Done => "Finished the last turn",
        };
        let plan = &self.transcript.plan;
        let progress = status
            .and_then(|s| s.progress)
            .map(|p| (p.current, p.total, false));
        let progress = progress.or_else(|| {
            let done = plan
                .iter()
                .filter(|e| e.status == PlanEntryStatus::Completed)
                .count() as u64;
            (!plan.is_empty() && state != AgentState::Idle).then_some((
                done,
                plan.len() as u64,
                true,
            ))
        });
        let mut card = div()
            .id("chat-status")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(p.panel_raised.hsla())
            .text_size(m.text_sm)
            .child(
                div().flex().child(
                    div()
                        .id("chat-status-pill")
                        .test_support()
                        .px(px(9.))
                        .py(px(3.))
                        .rounded(px(8.))
                        .bg(color.alpha(0.18))
                        .text_color(color.hsla())
                        .text_size(px(10.5))
                        .font_weight(FontWeight::BOLD)
                        .child(state_name(state).to_uppercase()),
                ),
            )
            .child(
                div()
                    .id("chat-status-text")
                    .test_support()
                    .px_1()
                    .when_some(text.clone(), |d, text| {
                        d.text_color(p.text.hsla()).child(text)
                    })
                    .when(text.is_none(), |d| {
                        d.text_color(p.text_subtle.hsla()).child(quiet)
                    }),
            );
        if let Some((current, total, from_plan)) = progress {
            let fraction = if total == 0 {
                0.
            } else {
                (current as f32 / total as f32).clamp(0., 1.)
            };
            let label = if from_plan {
                format!("Plan: {current} of {total} done")
            } else {
                format!("{current} of {total}")
            };
            card = card.child(
                div()
                    .id("chat-status-progress")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px_1()
                    .child(
                        div()
                            .flex_1()
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(p.surface.hsla())
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fraction))
                                    .rounded(px(2.))
                                    .bg(color.hsla()),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(m.text_label)
                            .text_color(p.text_muted.hsla())
                            .child(label),
                    ),
            );
        }
        if let Some(label) = self
            .latest_info(cx)
            .and_then(|i| tool_use_label(&i.tool_use))
        {
            card = card.child(
                div()
                    .id("chat-tool-use")
                    .test_support()
                    .px_1()
                    .text_size(m.text_label)
                    .text_color(p.text_muted.hsla())
                    .child(label),
            );
        }
        if let Some(info) = self.latest_info(cx)
            && let Some(label) = editor_tools_label(info)
        {
            let dot = match info.editor_tools {
                Some(EditorTools::Connected) => p.sage,
                Some(EditorTools::Failed) => p.rose,
                _ => p.text_subtle,
            };
            card = card.child(
                div()
                    .id("chat-editor-tools")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px_1()
                    .text_size(m.text_label)
                    .text_color(p.text_muted.hsla())
                    .child(div().flex_none().size(px(6.)).rounded_full().bg(dot.hsla()))
                    .child(label),
            );
        }
        card.into_any_element()
    }

    fn render_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let card = || {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(14.))
                .py(px(12.))
                .rounded(px(14.))
                .bg(p.panel_raised.hsla())
                .text_size(m.text_sm)
        };
        let tr = &self.transcript;
        let mut plan = card()
            .id("chat-plan")
            .test_support()
            .child(section_label("Plan", cx));
        if tr.plan.is_empty() {
            plan = plan.child(
                div()
                    .px_2()
                    .text_color(p.text_subtle.hsla())
                    .child("No plan shared yet"),
            );
        }
        for (n, entry) in tr.plan.iter().enumerate() {
            let (glyph, color, text) = match entry.status {
                PlanEntryStatus::Completed => (Icon::Check, p.sage.hsla(), p.text.hsla()),
                PlanEntryStatus::InProgress => (Icon::CircleDot, p.sand.hsla(), p.text.hsla()),
                PlanEntryStatus::Pending => {
                    (Icon::Circle, p.text_muted.hsla(), p.text_muted.hsla())
                }
            };
            plan = plan.child(
                div()
                    .id(("chat-plan-entry", n))
                    .test_support()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .px_2()
                    .text_color(text)
                    .child(div().pt(px(3.)).child(icon(glyph, px(12.), color)))
                    .child(div().flex_1().child(entry.content.clone())),
            );
        }
        let files = tr.changed_files();
        let mut changes = card().id("chat-changes").test_support().child(
            div()
                .flex()
                .justify_between()
                .child(section_label("Changes", cx))
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .text_size(m.text_label)
                        .text_color(p.text_subtle.hsla())
                        .child(match files.len() {
                            0 => String::new(),
                            1 => "1 file".into(),
                            n => format!("{n} files"),
                        }),
                ),
        );
        if files.is_empty() {
            changes = changes.child(
                div()
                    .px_2()
                    .text_color(p.text_subtle.hsla())
                    .child("No changes yet"),
            );
        }
        for (n, (path, added, removed)) in files.into_iter().enumerate() {
            let action = OpenLocation {
                path: path.clone(),
                line: None,
                end: None,
            };
            let focus = self.focus.clone();
            changes = changes.child(
                div()
                    .id(("chat-change", n))
                    .test_support()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .cursor_pointer()
                    .child(div().truncate().child(file_name(&path).to_owned()))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .flex_none()
                            .child(div().text_color(p.green.hsla()).child(format!("+{added}")))
                            .when(removed > 0, |d| {
                                d.child(
                                    div().text_color(p.rose.hsla()).child(format!("−{removed}")),
                                )
                            }),
                    )
                    .on_click(move |_, window, cx| {
                        window.focus(&focus, cx);
                        window.dispatch_action(Box::new(action.clone()), cx);
                    }),
            );
        }
        // The cards stack at their own height; when they are taller than
        // the tab, the panel scrolls. (Cards that shrank to fit used to
        // paint over each other in a short window.)
        div()
            .id("chat-session-panel")
            .test_support()
            .flex_shrink(1.)
            .w(px(300.))
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(p.surface.hsla())
            .child(
                div()
                    .id("chat-session-cards")
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .px(px(16.))
                    .py(px(14.))
                    .child(self.render_status(cx))
                    .child(plan)
                    .child(self.render_criteria(cx))
                    .child(self.render_walkthroughs(cx))
                    .child(changes)
                    .child(self.render_rules(cx)),
            )
            .into_any_element()
    }
}

fn resolved_label(request: &PermissionRequest, outcome: Option<&PermissionOutcome>) -> String {
    match outcome {
        Some(PermissionOutcome::Selected { option_id }) => request
            .options
            .iter()
            .find(|o| &o.id == option_id)
            .map_or_else(
                || format!("Answered: {option_id}"),
                |o| format!("Answered: {}", o.name),
            ),
        Some(PermissionOutcome::Answered { .. }) => "Answered".into(),
        Some(PermissionOutcome::Declined) => "Declined".into(),
        Some(PermissionOutcome::Cancelled) | None => "Cancelled before an answer".into(),
    }
}

/// The status card's tool-use line: the Coqo tools (core and mod) the agent
/// called, most used first ("Coqo tools: set_status 5 · ask_question 2"),
/// or `None` before it called any.
pub(crate) fn tool_use_label(stats: &[ToolUse]) -> Option<String> {
    let mut coqo: Vec<&ToolUse> = stats
        .iter()
        .filter(|u| matches!(u.group, ToolGroup::Coqo | ToolGroup::Mod))
        .collect();
    if coqo.is_empty() {
        return None;
    }
    // Stable: ties keep the order of first use.
    coqo.sort_by_key(|u| std::cmp::Reverse(u.count));
    let parts: Vec<String> = coqo
        .iter()
        .map(|u| format!("{} {}", u.name, u.count))
        .collect();
    Some(format!("Coqo tools: {}", parts.join(" · ")))
}

/// Whether the session's `coqo-editor` tools are connected (#201): none
/// before its agent started, or without a workspace.
pub(crate) fn editor_tools_label(info: &SessionInfo) -> Option<String> {
    let status = match info.editor_tools? {
        EditorTools::Connected => "connected",
        EditorTools::Disconnected => "not connected",
        EditorTools::Off => "off",
        EditorTools::Failed => {
            return Some(match &info.editor_tools_reason {
                Some(reason) => format!("Editor tools: failed · {reason}"),
                None => "Editor tools: failed".into(),
            });
        }
    };
    Some(format!("Editor tools: {status}"))
}

/// Where usage is billed, from the provider's auth status.
fn billing_label(t: &Transcript) -> Option<String> {
    let auth = t.auth.as_ref()?;
    let named = auth.label.clone().or_else(|| auth.plan.clone());
    let label = match auth.kind {
        AuthKind::Account => named.unwrap_or_else(|| "your plan".into()),
        AuthKind::ApiKey => named.unwrap_or_else(|| "API key".into()),
        AuthKind::Gateway => named.unwrap_or_else(|| "gateway".into()),
        AuthKind::External => named.unwrap_or_else(|| "cloud provider".into()),
        AuthKind::None => return Some("Signed out".into()),
        AuthKind::Unknown => return named.map(|n| format!("Billing: {n}")),
    };
    Some(format!("Billing: {label}"))
}

/// Adapter hook (Claude): the title of the tool call the Claude adapter
/// reports a context compaction as (`_meta.claudeCode.toolName` is
/// `compact`). Another agent's tool calls never match it, so they show
/// their own titles; #639 moves it behind the adapter.
const COMPACTION_TITLE: &str = "Compact conversation";

/// What a tool call's row says: its title, except for the compaction
/// Claude Code reports as a tool call.
fn tool_title(call: &coqo_protocol::methods::agents::ToolCall) -> String {
    if call.title.is_empty() {
        "Tool call".to_owned()
    } else if call.title == COMPACTION_TITLE {
        match call.status {
            ToolCallStatus::Completed => "Context compacted".to_owned(),
            ToolCallStatus::Failed => "Compacting the context failed".to_owned(),
            _ => "Compacting the context…".to_owned(),
        }
    } else {
        call.title.clone()
    }
}

/// How full the context is, 0 to 1, when the session reports the used
/// tokens and the context size.
fn context_fill(t: &Transcript) -> Option<f32> {
    let usage = t.usage.as_ref()?;
    match (usage.used_tokens, usage.context_size) {
        (Some(used), Some(size)) if size > 0 => Some((used as f64 / size as f64).min(1.0) as f32),
        _ => None,
    }
}

/// The tokens behind the context fill, for its tooltip. ACP's
/// `usage_update` reports the used tokens and the context size; no agent
/// reports where it compacts, so no threshold is shown (#602).
fn context_tip(t: &Transcript) -> Option<String> {
    let usage = t.usage.as_ref()?;
    match (usage.used_tokens, usage.context_size) {
        (Some(used), Some(size)) => Some(format!(
            "{} of {} tokens in context. The agent may compact it near the limit.",
            format_tokens(used),
            format_tokens(size)
        )),
        (Some(used), None) => Some(format!("{} tokens in context", format_tokens(used))),
        _ => None,
    }
}

/// Context use (a percentage when the size is known), and cost where it is
/// a real charge.
fn usage_label(t: &Transcript) -> Option<String> {
    let usage = t.usage.as_ref()?;
    let mut parts = Vec::new();
    match (context_fill(t), usage.used_tokens) {
        (Some(fill), _) => parts.push(format!("{}% of context", (fill * 100.0).round())),
        (None, Some(used)) => parts.push(format!("{} tokens", format_tokens(used))),
        _ => {}
    }
    // On a plan login the SDK's cost is notional, not a charge.
    let charged = t
        .auth
        .as_ref()
        .is_some_and(|a| matches!(a.kind, AuthKind::ApiKey | AuthKind::External));
    if let (true, Some(cost)) = (charged, &usage.cost) {
        parts.push(format!("{:.2} {}", cost.amount, cost.currency));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl Render for ChatTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_question_forms(window, cx);
        self.apply_focus(window, cx);
        self.apply_question_focus(window, cx);
        let banners = self.render_banners(cx);
        let composer = self.render_composer(cx);
        let panel = self.render_panel(cx);
        let state = self.state(cx);
        let t = cx.tokens();
        let p = &t.palette;
        let transcript = list(
            self.list.clone(),
            cx.processor(|this, ix: usize, window, cx| this.render_entry(ix, window, cx)),
        )
        .size_full();
        let empty = self.transcript.entries.is_empty();
        div()
            .id("chat-tab")
            .test_support()
            .key_context("ChatTab")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &CancelTurn, _, cx| this.cancel(cx)))
            .on_action(cx.listener(|this, _: &RetryPrompt, window, cx| this.retry(window, cx)))
            .on_action(cx.listener(|this, _: &ForkChat, window, cx| {
                window.dispatch_action(
                    Box::new(StartFromChat {
                        session: this.session.0.clone(),
                        through: None,
                        prompt: None,
                    }),
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &RenameChat, window, cx| {
                let title = this.title(cx).to_string();
                let restore = Some(this.composer.read(cx).focus_handle(cx));
                rename::start(this.session.clone(), title, Place::Tab, restore, window, cx);
            }))
            .size_full()
            .flex()
            .bg(p.panel.hsla())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("chat-transcript")
                            .test_support()
                            .flex_1()
                            .min_h_0()
                            .text_size(px(13.5))
                            .line_height(px(21.))
                            .when(!empty, |d| d.child(transcript))
                            .when(empty, |d| {
                                d.child(
                                    div()
                                        .size_full()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .justify_center()
                                        .gap_2()
                                        .text_color(p.text_subtle.hsla())
                                        .child(agent_dot(state, "chat-state", cx))
                                        .child("Ask the agent anything about this workspace."),
                                )
                            }),
                    )
                    .child(
                        column(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(10.))
                                .children(banners)
                                .child(composer),
                        )
                        .pt(px(12.))
                        .pb(px(18.)),
                    ),
            )
            .child(panel)
    }
}
