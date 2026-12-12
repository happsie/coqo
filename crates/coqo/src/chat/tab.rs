// SPDX-License-Identifier: Apache-2.0

//! The chat tab (design board 1): a centred reading column with the
//! transcript in a virtual list and the composer below it, and the session
//! panel (state and the agent's status, the Coqo tools it used, plan,
//! acceptance criteria, changed files) on the right.
//!
//! The tab follows its session with a [`Resumable`]: `sessions/get` (info,
//! title, provider), then `sessions/updates` from seq 0, so a restored tab
//! replays the whole transcript and then follows the live stream. After a
//! reconnect, or a subscription that ended with an error, it resubscribes
//! from the last seq it applied; a `RESUME_GAP` starts over.
//!
//! The composer (mentions, slash commands, the provider and mode dropdowns,
//! prompt history) is in [`composer`]; permission cards, their keys and the
//! workspace's permission rules are in [`permission`]; the agent's own
//! questions (`AskUserQuestion`, forms) are in [`question`]; the acceptance
//! criteria card is in [`criteria`].

pub(crate) mod composer;
mod criteria;
mod findings;
mod handoff;
mod images;
mod permission;
mod question;
mod queue;
mod resize;
mod skeletons;
mod summary;
mod team;
mod tools;
mod walkthroughs;

#[cfg(test)]
pub(crate) use summary::{PANEL_OPEN, PanelShownByDefault};
#[cfg(test)]
pub(crate) use walkthroughs::{coverage_label, published_label};

use std::collections::{HashMap, HashSet};

use coqo_protocol::{
    methods::agents::{
        AgentState, AuthKind, AutoCompactAt, Cancel, ContentBlock, ContextLimit, EditorTools, Get,
        LimitSource, PermissionOptionKind, PermissionOutcome, PermissionRequest,
        PermissionRequestId, PlanEntryStatus, ProviderAction, ProviderActionRun, ProviderInfo,
        Providers, RespondPermission, RespondPermissionParams, SessionId, SessionInfo,
        SessionParams, SessionSnapshot, SessionUpdate, ToolCallStatus, ToolGroup, ToolKind,
        ToolUse, Updates, auto_compact_setting,
    },
    methods::{questions::ThreadPrompt, threads::ReviewLink},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::TabItem,
    gpui::{
        AnyElement, App, AppContext as _, Context, DragMoveEvent, Entity, ExternalPaths,
        FocusHandle, Focusable as _, FontWeight, Hsla, InteractiveElement as _, IntoElement,
        ListAlignment, ListState, ParentElement as _, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
        component::input::Escape as InputEscape, div, list, prelude::FluentBuilder as _, px,
        relative,
    },
    input::{PromptInput, PromptInputEvent},
    resize::{Axis, edge},
    serde_json::{Value, json},
    text::markdown,
    widgets::{
        ButtonKind, Icon, TestSupportExt as _, button_frame, icon, raised, section_label, tooltip,
    },
};

use super::{
    CancelTurn, ForkChat, KIND, RejectPermission, RenameChat, RetryPrompt, RunInTerminal,
    SkipQuestions, StartFromChat, agent_dot, attention_label,
    diff::{DiffLine, DiffPreview, LineKind, file_name},
    list::ChatList,
    rename::{self, Place},
    sign_in_help, state_color, state_name,
    transcript::{Entry, NoticeKind, Transcript},
};
use crate::activity::AgentActivity;
use crate::daemon::{Daemon, DaemonError, DaemonEvent};
use crate::resize::PanelSize;
use crate::resume::{Failed, Resumable, Stage, Update};

/// A provider's setup action in the agent dropdown.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Setup {
    /// Running, under the action's label.
    Running(String),
    /// Failed, with the error to show on the provider's row.
    Failed(String),
}

/// The session's snapshot and its updates, across reconnects.
type Feed = Resumable<SessionSnapshot, SessionUpdate>;

/// Width of the reading column.
const COLUMN: f32 = 960.;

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
    /// Acceptance criteria the user unfolded, by id.
    criteria_open: HashSet<String>,
    /// The session panel's width; the user drags its left edge.
    panel_width: PanelSize,
    /// Whether the session panel is open; the summary bar flips it.
    panel_open: summary::PanelOpen,
    /// The last failed request, shown above the composer.
    error: Option<String>,
    /// A sign-in button for `error`, when it is a provider's "needs you to
    /// sign in" (the button shows only while the error is that text).
    error_sign_in: Option<(String, ProviderAction)>,
    /// Setup actions of providers that aren't ready, by provider id, while
    /// they run or after they failed.
    setup: HashMap<String, Setup>,
    focus: FocusHandle,
    /// `agents/providers`, for the provider dropdown and capabilities.
    providers: Vec<ProviderInfo>,
    /// The composer's completion popover or open dropdown.
    popover: Option<composer::Popover>,
    /// Where the `@` or `/` word that was dismissed with Esc starts.
    dismissed: Option<usize>,
    /// Where the click that closed a dropdown was, so it doesn't reopen it.
    closed_by: Option<coqo_ui::gpui::Point<coqo_ui::gpui::Pixels>>,
    /// The walkthrough entry whose uncovered-hunks list is open.
    coverage_open: Option<usize>,
    /// Where the click that closed that list was, so its chip doesn't
    /// reopen it.
    coverage_closed_by: Option<coqo_ui::gpui::Point<coqo_ui::gpui::Pixels>>,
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
    /// A prompt is on its way: mentions are read and `sessions/prompt` waits
    /// for the turn to start. The Send button spins meanwhile.
    sending: bool,
    /// A move to the agent's CLI or back is on its way (#1081).
    handing_off: bool,
    /// How many prompts were dispatched: a reply only ends `sending` if
    /// no later prompt is on its way.
    dispatches: u64,
    /// A turn ended while a prompt was on its way, with messages queued.
    drain_when_sent: bool,
    /// Permission focus, "remember" ticks and the workspace's rules.
    permissions: permission::Permissions,
    /// The agent's own questions: what is filled in, and their focus.
    questions: question::QuestionCards,
    /// Findings in the agent's messages, pinned as notes (#345).
    findings: findings::Findings,
    /// Images waiting in the composer, and thumbnails of sent ones (#745).
    images: images::Images,
    /// Messages sent while a turn runs, to send when it ends (#764).
    queue: Vec<queue::Queued>,
    /// The workspace's skeletons, for the skeleton cards (#420).
    skeletons: Option<Entity<crate::skeleton_status::WorkspaceSkeletons>>,
    /// What the team card follows (ADR 0057).
    team: team::Team,
    /// The wall clock in milliseconds since the Unix epoch, for the elapsed
    /// time of running tool calls (a fixed clock in tests).
    clock: std::rc::Rc<dyn Fn() -> i64>,
    /// Redraws once a second while a tool call runs, for its elapsed time.
    ticker: Option<Task<()>>,
    /// Follows the session; replaced when the tab shows another session.
    feed: Option<(Entity<Feed>, [Subscription; 2])>,
    /// Updates the feed delivered, applied together once it pauses (a
    /// replay arrives in a burst).
    pending: Vec<(u64, SessionUpdate)>,
    _flush: Option<Task<()>>,
    /// Fetches the providers, and the info again after a reconnect.
    _refresh: Option<Task<()>>,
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
            this.close_coverage(None, cx);
        });
        let composer = cx.new(|cx| {
            let mut input = PromptInput::new(
                "Message the agent. @ to mention, / for commands and skills",
                2,
                8,
                window,
                cx,
            );
            input.set_paste_images(true);
            input.set_links(true);
            // The composer's text stays readable (the thin scale).
            input.set_text_size(px(13.5));
            input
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
                PromptInputEvent::PasteImage => this.paste_image(cx),
            },
        )];
        if let Some(daemon) = Daemon::global(cx) {
            // The feed resubscribes by itself; the providers and the info
            // are fetched again.
            subscriptions.push(cx.subscribe(&daemon, |this, _, event, cx| match event {
                DaemonEvent::Connected => this.refresh(cx),
                DaemonEvent::Disconnected => this._refresh = None,
            }));
        }
        if let Some(chats) = ChatList::global(cx) {
            subscriptions.push(cx.observe(&chats, |_, _, cx| cx.notify()));
        }
        // The team card and "Started by" follow the sessions' `parent`.
        if let Some(activity) = AgentActivity::global(cx) {
            subscriptions.push(cx.observe(&activity, |this, _, cx| {
                this.sync_team(cx);
                cx.notify();
            }));
        }
        // The context meter follows the provider's "Auto-compact at" (#602).
        subscriptions.push(cx.observe_global::<crate::settings::Settings>(|this, cx| {
            // "Hide tool calls" changes the rows' heights (#1114).
            this.list.remeasure_items(0..this.transcript.entries.len());
            cx.notify()
        }));
        let mut this = Self {
            session,
            info: None,
            provider_name: None,
            transcript: Transcript::default(),
            list,
            composer,
            expanded: HashSet::new(),
            criteria_open: HashSet::new(),
            panel_width: PanelSize::load(&resize::PANEL_WIDTH, window, cx),
            panel_open: summary::PanelOpen::load(window, cx),
            error: None,
            error_sign_in: None,
            setup: HashMap::new(),
            focus: cx.focus_handle(),
            providers: Vec::new(),
            popover: None,
            dismissed: None,
            closed_by: None,
            coverage_open: None,
            coverage_closed_by: None,
            menu_scroll: coqo_ui::gpui::ScrollHandle::new(),
            sub_scroll: coqo_ui::gpui::ScrollHandle::new(),
            menu_geometry: std::rc::Rc::default(),
            files: composer::FileIndex::default(),
            targets: HashMap::new(),
            history: None,
            switching: false,
            sending: false,
            handing_off: false,
            dispatches: 0,
            drain_when_sent: false,
            permissions: permission::Permissions::new(cx.focus_handle()),
            questions: question::QuestionCards::new(cx.focus_handle()),
            findings: findings::Findings::default(),
            images: images::Images::default(),
            queue: Vec::new(),
            skeletons: None,
            team: team::Team::default(),
            clock: std::rc::Rc::new(crate::alerts::now_ms),
            ticker: None,
            feed: None,
            pending: Vec::new(),
            _flush: None,
            _refresh: None,
            _index: None,
            _subscriptions: subscriptions,
        };
        this.follow(cx);
        this.sync_team(cx);
        this
    }

    /// The session this tab shows.
    pub fn session(&self) -> &SessionId {
        &self.session
    }

    /// The folded transcript.
    pub fn transcript(&self) -> &Transcript {
        &self.transcript
    }

    /// The composer.
    #[cfg(test)]
    pub fn composer(&self) -> &Entity<PromptInput> {
        &self.composer
    }

    /// Show `info` and a provider name without a daemon (screenshots).
    #[cfg(test)]
    pub fn set_preview(&mut self, info: SessionInfo, provider: &str, cx: &mut Context<Self>) {
        // The agent has a CLI, so the pictures show the terminal icon (#1234).
        self.providers = vec![ProviderInfo {
            id: info.provider.clone(),
            name: provider.to_owned(),
            kind: coqo_agents::model::ProviderKind::Acp,
            description: None,
            available: true,
            capabilities: Some(coqo_agents::model::ProviderCapabilities {
                resume: true,
                modes: true,
                images: true,
                embedded_context: true,
                terminal: true,
                terminal_start: true,
            }),
            status: None,
            roles: Default::default(),
        }];
        self.info = Some(info);
        self.provider_name = Some(provider.to_owned());
        cx.notify();
    }

    /// The providers the daemon offers.
    /// Whether a prompt is on its way (#760).
    #[cfg(test)]
    pub fn sending(&self) -> bool {
        self.sending
    }

    #[cfg(test)]
    pub fn set_sending(&mut self, sending: bool, cx: &mut Context<Self>) {
        self.sending = sending;
        cx.notify();
    }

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

    /// Follow [`Self::session`]: its snapshot, then its updates from seq 0
    /// (the whole transcript), resuming across reconnects and errors.
    pub(super) fn follow(&mut self, cx: &mut Context<Self>) {
        use futures_util::{FutureExt as _, TryFutureExt as _};
        let (get, updates) = (self.params(), self.params());
        let feed = cx.new(|cx| {
            Resumable::new(
                move |daemon| {
                    daemon
                        .request::<Get>(get.clone())
                        .map_ok(|snapshot| (snapshot, 0))
                        .boxed()
                },
                move |daemon, since| {
                    daemon
                        .subscribe_since::<Updates>(updates.clone(), since)
                        .boxed()
                },
                cx,
            )
        });
        let subscriptions = [
            cx.subscribe(&feed, |this, _, update: &Update<_, _>, cx| {
                this.on_feed(update, cx)
            }),
            cx.subscribe(&feed, |this, _, failed: &Failed, cx| {
                this.error = Some(match failed.stage {
                    Stage::Snapshot => format!("Couldn't open this chat: {}", failed.error),
                    Stage::Subscribe => format!("Lost this chat's updates: {}", failed.error),
                });
                cx.notify();
            }),
        ];
        self.feed = Some((feed, subscriptions));
        self.pending.clear();
        self._flush = None;
        self.load_providers(cx);
    }

    fn on_feed(&mut self, update: &Update<SessionSnapshot, SessionUpdate>, cx: &mut Context<Self>) {
        match update {
            Update::Snapshot(snapshot) => {
                if self.transcript.head > 0 || !self.pending.is_empty() {
                    // After a `RESUME_GAP` the daemon replays from the
                    // start: start over.
                    self.pending.clear();
                    self.transcript = Transcript::default();
                    self.expanded.clear();
                    self.coverage_open = None;
                    self.list.reset(0);
                }
                self.on_snapshot(snapshot.clone(), cx);
            }
            Update::Event(event) => {
                self.pending.push((event.seq, event.event.clone()));
                if self._flush.is_none() {
                    // Runs once the feed has delivered what has arrived.
                    self._flush = Some(cx.spawn(async move |this, cx| {
                        this.update(cx, |this, cx| {
                            this._flush = None;
                            let batch = std::mem::take(&mut this.pending);
                            this.apply(batch, cx);
                        })
                        .ok();
                    }));
                }
            }
        }
    }

    /// After a reconnect: the providers, and the session's info, again (the
    /// feed resumes the updates).
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let get = self
            .info
            .is_some()
            .then(|| daemon.read(cx).request::<Get>(self.params()));
        let providers = daemon.read(cx).request::<Providers>(());
        self._refresh = Some(cx.spawn(async move |this, cx| {
            if let Some(Ok(snapshot)) = match get {
                Some(get) => Some(get.await),
                None => None,
            } {
                this.update(cx, |this, cx| this.on_snapshot(snapshot, cx))
                    .ok();
            }
            if let Ok(providers) = providers.await {
                this.update(cx, |this, cx| this.set_providers(providers, cx))
                    .ok();
            }
        }));
    }

    /// Fetch the providers (the dropdown, capabilities, the agent's name).
    fn load_providers(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let providers = daemon.read(cx).request::<Providers>(());
        self._refresh = Some(cx.spawn(async move |this, cx| {
            if let Ok(providers) = providers.await {
                this.update(cx, |this, cx| this.set_providers(providers, cx))
                    .ok();
            }
        }));
    }

    fn set_providers(&mut self, providers: Vec<ProviderInfo>, cx: &mut Context<Self>) {
        self.providers = providers;
        self.name_provider();
        cx.notify();
    }

    /// The session's provider's name, once both are known.
    fn name_provider(&mut self) {
        let Some(id) = self.info.as_ref().map(|i| &i.provider) else {
            return;
        };
        if let Some(name) = self.providers.iter().find(|p| &p.id == id) {
            self.provider_name = Some(name.name.clone());
        }
    }

    /// The tab's feed, for tests.
    #[cfg(test)]
    pub fn feed(&self) -> Option<&Entity<Feed>> {
        self.feed.as_ref().map(|(feed, _)| feed)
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
        self.name_provider();
        self.follow_skeletons(cx);
        self.start_findings(snapshot.head, cx);
        self.ensure_rules(cx);
        cx.notify();
    }

    /// Apply updates and tell the list which rows changed.
    pub fn apply(&mut self, updates: Vec<(u64, SessionUpdate)>, cx: &mut Context<Self>) {
        self.note_permission_updates(&updates, cx);
        let before = self.transcript.entries.len();
        let was_running = self.transcript.running;
        let changes = self.transcript.apply_all(updates);
        if changes.is_empty() {
            return;
        }
        if was_running && !self.transcript.running {
            self.send_queued(cx);
        }
        self.jump_to_pending();
        self.jump_to_question();
        let after = self.transcript.entries.len();
        if after > before {
            self.list.splice(before..before, after - before);
            // The row before the new ones may sit closer to them now.
            if before > 0 {
                self.list.remeasure_items(before - 1..before);
            }
        }
        for ix in changes.updated {
            self.list.remeasure_items(ix..ix + 1);
        }
        self.scan_findings(cx);
        self.reveal_pending();
        self.tick_while_tools_run(cx);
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
        if self.permissions.answered.contains(&request) {
            return;
        }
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
            self.permissions.answered.insert(request);
            self.spawn_request_or(
                call,
                "Couldn't answer the permission request",
                move |this, _| {
                    this.permissions.answered.remove(&request);
                },
                cx,
            );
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
        self.spawn_request_or(request, what, |_, _| {}, cx);
    }

    /// [`Self::spawn_request`], running `on_error` when the request fails.
    fn spawn_request_or<T: 'static>(
        &mut self,
        request: impl Future<Output = Result<T, DaemonError>> + 'static,
        what: &'static str,
        on_error: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            if let Err(e) = request.await {
                this.update(cx, |this, cx| {
                    this.error = Some(format!("{what}: {e}"));
                    on_error(this, cx);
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

    /// The latest info: from the app's agent activity (kept current by
    /// `sessions/changes`; the sidebar list shows the same), or the
    /// snapshot.
    fn latest_info<'a>(&'a self, cx: &'a App) -> Option<&'a SessionInfo> {
        AgentActivity::global(cx)
            .and_then(|a| a.read(cx).info(&self.session))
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

/// "1M", "1.5M", "200k", "1.2k", "800".
fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        let m = format!("{:.1}", n as f64 / 1e6);
        format!("{}M", m.strip_suffix(".0").unwrap_or(&m))
    } else if n >= 10_000 {
        format!("{}k", n / 1000)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

/// Whether the transcript leaves tool calls out (#1114).
fn hide_tools(cx: &App) -> bool {
    crate::settings::get(cx).bool(crate::settings::HIDE_TOOL_CALLS, None)
}

impl ChatTab {
    fn render_entry(&mut self, ix: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // Rendered from a borrow: an entry can be large (a tool call holds
        // its diffs' texts and output), and every visible row is drawn on
        // each streamed chunk.
        let this = &*self;
        let body = match this.transcript.entries.get(ix) {
            None => return div().into_any_element(),
            Some(Entry::Agent { text }) => {
                let text = text.clone();
                self.render_agent(ix, text, cx)
            }
            Some(Entry::User { content }) => match review_link(content) {
                Some(link) => this.render_review(ix, &link, content, cx),
                None => this.render_user(ix, content, cx),
            },
            Some(Entry::Command { text }) => this.render_command(ix, text.clone(), cx),
            Some(Entry::ChildNote(note)) => this.render_child_note(ix, note, cx),
            Some(Entry::WalkthroughAsked) => this.render_walkthrough_asked(ix, cx),
            Some(Entry::TurnStart { .. }) => this.render_turn_start(ix, cx),
            Some(Entry::Thought { text }) => this.render_thought(ix, text.clone(), cx),
            Some(Entry::Tool(_)) if hide_tools(cx) => return div().into_any_element(),
            Some(Entry::Tool(tool)) => this.render_tool(ix, tool, cx),
            Some(Entry::Permission {
                request, outcome, ..
            }) if request.is_question() => {
                this.render_question_request(ix, request, outcome.as_ref(), window, cx)
            }
            Some(Entry::Permission {
                request,
                outcome,
                by_rule,
                ..
            }) => {
                // A request a workspace rule answered leaves no trace in
                // the chat; the rule itself is listed in the session panel.
                if by_rule.is_some() {
                    return div().into_any_element();
                }
                this.render_permission(ix, request, outcome.as_ref(), cx)
            }
            Some(Entry::Notice { kind, text }) => this.render_notice(ix, *kind, text.clone(), cx),
            Some(Entry::Question(question)) => this.render_question(ix, question, cx),
            Some(Entry::Walkthrough(w)) => this.render_walkthrough_card(ix, w, cx),
            Some(Entry::WalkthroughUpdated(w)) => this.render_walkthrough_updated(ix, w, cx),
            Some(Entry::Skeleton(s)) => this.render_skeleton_card(ix, s, cx),
        };
        let top = if ix == 0 { px(18.) } else { px(0.) };
        // Tool calls in a row sit close together, as a list of one-line rows.
        let tools = |i: usize| matches!(self.transcript.entries.get(i), Some(Entry::Tool(_)));
        let bottom = if tools(ix) && tools(ix + 1) {
            px(2.)
        } else {
            px(14.)
        };
        column(body).pt(top).pb(bottom).into_any_element()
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
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(14.))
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
                                    button_frame(ButtonKind::Raised, false, cx)
                                        .id(("chat-review-open", ix))
                                        .test_support()
                                        .child("Open diff")
                                        .on_click(move |_, window, cx| {
                                            window.focus(&focus, cx);
                                            window.dispatch_action(Box::new(action.clone()), cx);
                                        }),
                                )
                            })
                            .child(
                                button_frame(ButtonKind::Quiet, false, cx)
                                    .id(("chat-review-show", ix))
                                    .test_support()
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
        let images = self.render_sent_images(ix, content, cx);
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
                ContentBlock::Image { .. } => {}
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
        // A prompt of images alone has no bubble, only its thumbnails.
        let bubbled = !text.is_empty() || asked.is_some() || !chips.is_empty();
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
                        .px(px(14.))
                        .py(px(10.))
                        .rounded_tl(px(14.))
                        .rounded_tr(px(14.))
                        .rounded_bl(px(14.))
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
            .children(images)
            .when(bubbled, |d| d.child(bubble))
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
            .px(px(14.))
            .py(px(10.))
            .rounded_tl(px(14.))
            .rounded_tr(px(14.))
            .rounded_bl(px(14.))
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
                        button_frame(ButtonKind::Quiet, true, cx)
                            .id(("chat-asked-show", ix))
                            .test_support()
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

    /// A diff as a band across a card (the permission card, board 2): on
    /// `panel`, edge to edge, no corners of its own. Without `header` it
    /// goes straight to the lines: the card's header names the file.
    fn render_diff_band(&self, diff: &DiffPreview, header: bool, cx: &App) -> AnyElement {
        self.diff_block(diff, cx.tokens().palette.panel.hsla(), false, header, cx)
    }

    /// A diff on `bg` (a tool call's row sits on the tab's own `panel`, so
    /// its diff takes `surface`), in a block with rounded corners.
    fn render_diff_on(&self, diff: &DiffPreview, bg: Hsla, cx: &App) -> AnyElement {
        self.diff_block(diff, bg, true, true, cx)
    }

    fn diff_block(
        &self,
        diff: &DiffPreview,
        bg: Hsla,
        rounded: bool,
        show_header: bool,
        cx: &App,
    ) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let header = format!(
            "{}{}",
            self.relative(&diff.path),
            if diff.created { " (new)" } else { "" }
        );
        let pad = if rounded { px(8.) } else { px(12.) };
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
                .px(pad)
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
            .when(rounded, |d| d.rounded(px(8.)))
            .bg(bg)
            .overflow_hidden()
            .py(px(4.))
            .when(show_header, |d| {
                d.child(
                    div()
                        .px(pad)
                        .pb(px(4.))
                        .text_color(p.text_subtle.hsla())
                        .child(header),
                )
            })
            .children(diff.lines.iter().map(line))
            .when(diff.truncated > 0, |d| {
                d.child(
                    div()
                        .px(pad)
                        .pt(px(4.))
                        .text_color(p.text_subtle.hsla())
                        .child(format!("… {} more lines", diff.truncated)),
                )
            })
            .into_any_element()
    }

    /// A command sent from Settings: one muted line, the whole text in
    /// its tooltip.
    fn render_command(&self, ix: usize, text: String, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let line = format!("From Settings: {text}");
        let tip = line.clone();
        div()
            .id(("chat-command", ix))
            .test_support()
            .flex()
            .items_center()
            .gap_2()
            .text_size(m.text_sm)
            .text_color(p.text_subtle.hsla())
            .child(icon(Icon::Settings, px(13.), p.text_subtle.hsla()))
            .child(div().flex_1().min_w_0().truncate().child(line))
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .into_any_element()
    }

    /// Coqo asked the agent for a walkthrough (walkthrough mode Always):
    /// one muted line.
    fn render_walkthrough_asked(&self, ix: usize, cx: &App) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        div()
            .id(("chat-walkthrough-asked", ix))
            .test_support()
            .flex()
            .items_center()
            .gap_2()
            .text_size(m.text_sm)
            .text_color(p.text_subtle.hsla())
            .child(icon(Icon::FileCode, px(13.), p.text_subtle.hsla()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child("Coqo asked for a walkthrough of the change"),
            )
            .tooltip(|_, cx| {
                tooltip(
                    "Walkthrough mode is Always, and the turn ended with changed files and no \
                     walkthrough.",
                    cx,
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
        let user = q.author.is_user();
        let verb = if user {
            "about"
        } else if q.kind.is_question() {
            "Asked about"
        } else {
            "Note on"
        };
        // One line: the first line of the agent's Markdown, as text.
        let title = q
            .body
            .lines()
            .map(|l| coqo_protocol::text::plain(l).trim().to_owned())
            .find(|l| !l.is_empty())
            .unwrap_or_default();
        // An open question that waits on the user has no line of its own:
        // the card is the state (the session still says it waits).
        let outcome = match q.status {
            QuestionStatus::Open if user => Some(("Pinned to the code".to_owned(), p.blue)),
            QuestionStatus::Dismissed if user => Some(("Resolved".to_owned(), p.text_subtle)),
            QuestionStatus::Answered => Some((
                format!(
                    "Answered: {}",
                    questions::answer_text(q).unwrap_or_default()
                ),
                p.sage,
            )),
            QuestionStatus::Dismissed => Some(("Dismissed".to_owned(), p.text_subtle)),
            QuestionStatus::Open if q.kind.is_question() => None,
            QuestionStatus::Open => Some(("Open".to_owned(), p.text_subtle)),
        };
        let id = q.id.0;
        div()
            .id(("chat-question", ix))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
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
            .children(outcome.map(|(outcome, color)| {
                div()
                    .id(("chat-question-outcome", ix))
                    .test_support()
                    .text_size(m.text_sm)
                    .text_color(color.hsla())
                    .child(outcome)
            }))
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
                    ProviderActionRun::Daemon | ProviderActionRun::ChatCommand { .. } => None,
                });
            let button = sign_in.map(|(label, action)| {
                button_frame(ButtonKind::Primary, false, cx)
                    .mt_1()
                    .id("chat-sign-in-terminal")
                    .test_support()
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
                    .gap(px(10.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(10.))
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
            let sign_in = self
                .error_sign_in
                .as_ref()
                .filter(|(text, _)| text == error)
                .and_then(|(_, a)| match a.run.clone() {
                    ProviderActionRun::Terminal { program, args } => {
                        Some((a.label.clone(), RunInTerminal { program, args }))
                    }
                    ProviderActionRun::Daemon | ProviderActionRun::ChatCommand { .. } => None,
                });
            banners.push(
                div()
                    .id("chat-error")
                    .test_support()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .text_size(m.text_sm)
                    .text_color(p.rose.hsla())
                    .child(icon(Icon::CircleAlert, px(13.), p.rose.hsla()))
                    .child(error.clone())
                    .children(sign_in.map(|(label, action)| {
                        button_frame(ButtonKind::Primary, true, cx)
                            .id("chat-error-sign-in")
                            .test_support()
                            .child(label)
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(Box::new(action.clone()), cx);
                            })
                    }))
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
            .gap(px(6.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .bg(p.panel_raised.hsla())
            .text_size(m.text_sm)
            .children(self.render_started_by(cx))
            .child(
                div().flex().child(
                    div()
                        .id("chat-status-pill")
                        .test_support()
                        .px(px(7.))
                        .py(px(1.))
                        .rounded(px(7.))
                        .bg(color.alpha(0.18))
                        .text_color(color.hsla())
                        .text_size(m.text_label)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(state_name(state)),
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
                .gap(px(4.))
                .px(px(12.))
                .py(px(10.))
                .rounded(px(10.))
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
        // The cards stack at their own height; when they are taller than
        // the tab, the panel scrolls. (Cards that shrank to fit used to
        // paint over each other in a short window.)
        // The cards are the scroller's own children, so the summary row can
        // open the panel at one of them.
        let team = self.render_team(cx);
        let plan_ix = 1 + usize::from(team.is_some());
        if let Some(card) = self.panel_open.target.take() {
            let ix = match card {
                summary::PanelCard::Status => 0,
                summary::PanelCard::Plan => plan_ix,
                summary::PanelCard::Criteria => plan_ix + 1,
            };
            self.panel_open.scroll.scroll_to_top_of_item(ix);
        }
        let scroller = div()
            .id("chat-session-cards")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.panel_open.scroll)
            .border_l_1()
            .border_color(p.surface.hsla())
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(12.))
            .py(px(12.))
            .child(self.render_status(cx))
            .children(team)
            .child(plan)
            .child(self.render_criteria(cx))
            .child(self.render_walkthroughs(cx))
            .child(self.render_skeleton_area(cx))
            // Only once there is a rule to show or forget.
            .when(!self.permissions.rules.is_empty(), |d| {
                d.child(self.render_rules(cx))
            });
        // The left edge drags; the handle straddles the border.
        div()
            .id("chat-session-panel")
            .test_support()
            .relative()
            .flex_shrink(1.)
            .w(self.panel_width.get())
            .min_w_0()
            .min_h_0()
            .child(scroller)
            .child(
                edge(
                    "chat-panel-handle",
                    Axis::Width,
                    px(6.),
                    resize::DraggedPanelEdge,
                )
                .test_support()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(-3.)),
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

/// What the context meter measures against (#602): where the provider's
/// "Auto-compact at" setting puts the agent's compaction, else the window
/// the agent reports. ACP's `usage_update` says only the window, and no
/// agent Coqo runs reports its threshold, so the setting is the user's. It
/// is read from ACP data and the setting alone, the same for any agent.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Meter {
    /// The limit, when known.
    limit: Option<ContextLimit>,
    /// Why the setting's text was ignored.
    problem: Option<String>,
}

impl Meter {
    /// The meter of `t`'s usage, with `setting` the provider's "Auto-compact
    /// at" text.
    pub(super) fn new(t: &Transcript, setting: Option<&str>) -> Self {
        let (at, problem) = match setting.map(AutoCompactAt::parse) {
            Some(Ok(at)) => (at, None),
            Some(Err(problem)) => (None, Some(problem)),
            None => (None, None),
        };
        Self {
            limit: t.usage.as_ref().and_then(|u| u.context_limit(at)),
            problem,
        }
    }
}

impl ChatTab {
    /// The context meter, with the session's provider's "Auto-compact at"
    /// as the settings have it now.
    pub(super) fn meter(&self, cx: &App) -> Meter {
        let setting = self.info.as_ref().and_then(|info| {
            cx.try_global::<crate::settings::Settings>()?
                .value(&auto_compact_setting(&info.provider), None)
        });
        Meter::new(&self.transcript, setting.as_ref().and_then(Value::as_str))
    }

    /// The context meter's label and tooltip, as the composer shows them.
    #[cfg(test)]
    pub fn context_meter(&self, cx: &App) -> (Option<String>, Option<String>) {
        let meter = self.meter(cx);
        (
            usage_label(&self.transcript, &meter),
            context_tip(&self.transcript, &meter),
        )
    }
}

/// How full the context is, 0 to 1, against the meter's limit.
fn context_fill(t: &Transcript, meter: &Meter) -> Option<f32> {
    let used = t.usage.as_ref()?.used_tokens?;
    let limit = meter.limit?;
    Some((used as f64 / limit.tokens as f64).min(1.0) as f32)
}

/// The tokens behind the context fill, and where the limit comes from, for
/// its tooltip.
fn context_tip(t: &Transcript, meter: &Meter) -> Option<String> {
    let usage = t.usage.as_ref()?;
    let used = format_tokens(usage.used_tokens?);
    let mut tip = match meter.limit {
        Some(ContextLimit {
            tokens,
            source: LimitSource::Window,
        }) => format!(
            "{used} of {} tokens in context. Limit: the context window the agent reports. \
             The agent may compact before it; set where in Settings › Agents.",
            format_tokens(tokens)
        ),
        Some(ContextLimit {
            tokens,
            source: LimitSource::AutoCompact(at),
        }) => {
            let at = match at {
                AutoCompactAt::Percent(p) => format!("{p}%"),
                AutoCompactAt::Tokens(t) => format_tokens(t),
            };
            let of_window = usage
                .context_size
                .filter(|w| *w > 0)
                .map(|w| format!(" of the {} window", format_tokens(w)))
                .unwrap_or_default();
            format!(
                "{used} of {} tokens before auto-compaction. Limit: auto-compact at \
                 {at}{of_window}, from Settings › Agents.",
                format_tokens(tokens)
            )
        }
        None => format!("{used} tokens in context."),
    };
    if let Some(problem) = &meter.problem {
        tip.push_str(&format!(" Auto-compact at: {problem}."));
    }
    Some(tip)
}

/// Context use (a percentage of the meter's limit, "62% of 200k", when it
/// is known), and cost where it is a real charge.
fn usage_label(t: &Transcript, meter: &Meter) -> Option<String> {
    let usage = t.usage.as_ref()?;
    let mut parts = Vec::new();
    match (context_fill(t, meter), meter.limit, usage.used_tokens) {
        (Some(fill), Some(limit), _) => parts.push(format!(
            "{}% of {}",
            (fill * 100.0).round(),
            format_tokens(limit.tokens)
        )),
        (_, _, Some(used)) => parts.push(format!("{} tokens", format_tokens(used))),
        _ => {}
    }
    parts.extend(cost_label(t));
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The cost of the session, where it is a real charge (API key or cloud
/// billing). On a plan login the SDK's cost is notional, not a charge.
fn cost_label(t: &Transcript) -> Option<String> {
    let charged = t
        .auth
        .as_ref()
        .is_some_and(|a| matches!(a.kind, AuthKind::ApiKey | AuthKind::External));
    let cost = t.usage.as_ref()?.cost.as_ref().filter(|_| charged)?;
    Some(format!("{:.2} {}", cost.amount, cost.currency))
}

/// Whether the provider says the user is signed out.
fn signed_out(t: &Transcript) -> bool {
    t.auth.as_ref().is_some_and(|a| a.kind == AuthKind::None)
}

impl Render for ChatTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_question_forms(window, cx);
        self.apply_focus(window, cx);
        self.apply_question_focus(window, cx);
        self.fetch_thumbs(cx);
        let banners = self.render_banners(cx);
        let queue = self.render_queue(cx);
        let composer = self.render_composer(cx);
        let summary = self.render_summary(cx);
        let panel = self.panel_open().then(|| self.render_panel(cx));
        let drop_listener = self.render_drop_listener(cx);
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
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    this.drag_files(event, cx)
                }),
            )
            .on_file_drop_exit(cx.listener(|this, _, _, cx| this.drag_files_gone(cx)))
            .on_drag_move(cx.listener(
                |this, e: &DragMoveEvent<resize::DraggedPanelEdge>, _, cx| this.resize_panel(e, cx),
            ))
            // A row from the file tree is mentioned (#748).
            .on_drop(cx.listener(
                |this, entry: &crate::files::tree::DraggedEntry, window, cx| {
                    this.mention_entry(entry, window, cx)
                },
            ))
            // While the coverage card is open, Esc closes it and nothing
            // else: whatever has focus (the composer, a permission or
            // question card, the transcript), the capture phase reaches this
            // root first.
            .capture_action(cx.listener(|this, _: &InputEscape, _, cx| this.coverage_takes_esc(cx)))
            .capture_action(cx.listener(|this, _: &CancelTurn, _, cx| this.coverage_takes_esc(cx)))
            .capture_action(
                cx.listener(|this, _: &RejectPermission, _, cx| this.coverage_takes_esc(cx)),
            )
            .capture_action(
                cx.listener(|this, _: &SkipQuestions, _, cx| this.coverage_takes_esc(cx)),
            )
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
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.panel.hsla())
            .child(drop_listener)
            .child(summary)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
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
                                                .child(
                                                    "Ask the agent anything about this workspace.",
                                                ),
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
                                        .children(queue)
                                        .child(composer),
                                )
                                .pt(px(12.))
                                // 14 px under the composer, as the boards.
                                .pb(px(14.)),
                            ),
                    )
                    .children(panel),
            )
    }
}
