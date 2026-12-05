// SPDX-License-Identifier: Apache-2.0

//! Agent-drafted commit messages (PLAN §7.7, #224, ADR 0024).
//!
//! The Git pane's "Draft" button asks an agent for a conventional-commit
//! message for what is staged, and puts the reply in the commit box.
//! Nothing is committed until the user presses Commit.
//!
//! Each draft runs in a short-lived session of its own, so the user's chats
//! stay as they were:
//! - the default provider (the user's own Claude Code over ACP when it is
//!   available, PLAN §7.3), titled "Commit message", with no workspace (so
//!   it isn't listed under CHATS and no workspace permission rule applies);
//! - the mode that asks before every change, as the provider names it
//!   ([`ProviderRoles::asking_mode`]), so anything but an answer is a
//!   permission request, and every one is rejected. A provider that names
//!   none, or a session that can't be put in it, doesn't draft: its mode
//!   might act without asking;
//! - the cheapest settings the agent offers, for this session only: the
//!   provider's cheap model ([`ProviderRoles::cheap_model`]) if the session
//!   offers it, else the lowest effort;
//! - one prompt with the staged diff (`HEAD` → index, capped) and the last
//!   commit subjects, asking for the message only and no tools;
//! - closed when the reply is in, or when the user cancels.
//!
//! The same session drafts a pull request's title and description for the
//! Git pane's "Create pull request" form (#756, [`super::pr_draft`]):
//! [`CommitDrafter::start_pr`], answered with [`DraftEvent::PrDrafted`].

use coqo_protocol::{
    Method,
    methods::{
        agents::{
            self as agm, ConfigOptionKind, ConfigValue, ContentBlock, CreateSessionParams,
            ModeChange, PermissionOptionKind, PermissionOutcome, PermissionRequest, ProviderInfo,
            ProviderRoles, RespondPermissionParams, SessionConfigOption, SessionId, SessionParams,
            SessionSnapshot, SessionUpdate, StopReason, config_category, current_mode, mode_change,
        },
        git::{self as gm, ChangedFile, DiffSide, FileDiff, LineKind},
        settings::DEFAULT_COMMIT_MESSAGE_PROMPT,
        workspace::{RootId, WorkspaceId},
    },
};
use coqo_ui::gpui::{
    App, AppContext as _, AsyncApp, Context, EventEmitter, Subscription, Task, WeakEntity,
};

use super::pr_draft::{self, PrSpec};
use crate::chat::preferred_provider;
use crate::daemon::{Daemon, DaemonEvent};

/// The draft session's title.
pub const SESSION_TITLE: &str = "Commit message";
/// Why a draft won't run in the session's mode.
const NOT_ASKING: &str =
    "Didn't draft: the agent couldn't be put in a mode that asks before every change";

/// The button's tooltip while the provider list loads.
pub(super) const LOOKING: &str = "Looking for an agent…";

/// How much diff text a prompt carries at most.
const MAX_DIFF_CHARS: usize = 40_000;
/// How much of one file's diff a prompt carries at most.
const MAX_FILE_CHARS: usize = 8_000;
/// How many files' diffs are fetched at most; the rest are only listed.
const MAX_DIFF_FILES: usize = 60;
/// How many changed files are listed at most.
const MAX_LISTED_FILES: usize = 200;
/// How many recent commit subjects show the repository's style.
const RECENT_COMMITS: u32 = 10;

/// What the drafter is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftState {
    Idle,
    /// A draft is on its way.
    Drafting,
    /// The last draft failed, with why.
    Failed(String),
}

/// Emitted by a [`CommitDrafter`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DraftEvent {
    /// A commit message for `root` came in.
    Drafted { root: RootId, message: String },
    /// A pull request's title and description for `root` came in.
    PrDrafted {
        root: RootId,
        title: String,
        body: String,
    },
}

/// What a draft is of.
#[derive(Clone, Debug)]
enum Job {
    /// The commit message for what is staged.
    Commit,
    /// A pull request from the branch.
    PullRequest(PrSpec),
}

/// What a draft is for.
#[derive(Clone, Debug)]
pub struct DraftRequest {
    pub workspace: WorkspaceId,
    pub root: RootId,
    /// The agent's working directory: the root's folder.
    pub cwd: String,
}

/// Drafts commit messages for one Git pane.
pub struct CommitDrafter {
    /// The agent providers; `None` until they are known.
    providers: Option<Vec<ProviderInfo>>,
    state: DraftState,
    /// Bumped by every start and cancel: a draft whose generation is gone
    /// was cancelled.
    generation: u64,
    /// The running draft's session, once it exists.
    session: Option<SessionId>,
    _providers: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for CommitDrafter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommitDrafter")
            .field("state", &self.state)
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<DraftEvent> for CommitDrafter {}

impl CommitDrafter {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(cx.subscribe(&daemon, |this, _, event, cx| match event {
                DaemonEvent::Connected => this.load_providers(cx),
                DaemonEvent::Disconnected => cx.notify(),
            }));
        }
        let mut this = Self {
            providers: None,
            state: DraftState::Idle,
            generation: 0,
            session: None,
            _providers: None,
            _subscriptions: subscriptions,
        };
        this.load_providers(cx);
        this
    }

    fn load_providers(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let call = daemon.read(cx).request::<agm::Providers>(());
        self._providers = Some(cx.spawn(async move |this, cx| {
            if let Ok(providers) = call.await {
                this.update(cx, |this, cx| {
                    this.providers = Some(providers);
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    pub fn state(&self) -> &DraftState {
        &self.state
    }

    pub fn is_drafting(&self) -> bool {
        self.state == DraftState::Drafting
    }

    /// The provider a draft goes to: the preferred available one.
    pub fn provider(&self) -> Option<&ProviderInfo> {
        preferred_provider(self.providers.as_deref()?)
    }

    /// Why the button can't draft now, for its tooltip; `None` when it
    /// can. `staged` is the number of staged files.
    pub fn unavailable(&self, staged: usize, cx: &App) -> Option<String> {
        if let Some(why) = self.no_agent(cx) {
            return Some(why);
        }
        (staged == 0).then(|| "Stage changes to draft a message".into())
    }

    /// Why no agent can draft now; `None` when one can.
    pub fn no_agent(&self, cx: &App) -> Option<String> {
        if !Daemon::global(cx).is_some_and(|d| d.read(cx).is_connected()) {
            return Some("coqod isn't connected".into());
        }
        let Some(providers) = &self.providers else {
            return Some(LOOKING.into());
        };
        if preferred_provider(providers).is_none() {
            let why = providers
                .iter()
                .find_map(|p| {
                    let status = p.status.as_ref().filter(|s| !s.ready)?;
                    Some(
                        status
                            .message
                            .clone()
                            .unwrap_or_else(|| format!("{} isn't set up yet", p.name)),
                    )
                })
                .unwrap_or_else(|| "No agent provider is installed yet".into());
            return Some(format!("No agent to draft with: {why}"));
        }
        preferred_provider(providers).and_then(cannot_draft)
    }

    /// Whether a draft may start: the button is enabled, or only the
    /// provider list is still on its way (a draft looks the provider up
    /// itself, so the command works on a pane that was just built).
    pub fn can_start(&self, staged: usize, cx: &App) -> bool {
        match self.unavailable(staged, cx) {
            None => true,
            Some(why) => why == LOOKING && staged > 0,
        }
    }

    /// Start drafting a message for what `request.root` has staged. A draft
    /// already running is cancelled first.
    pub fn start(&mut self, request: DraftRequest, cx: &mut Context<Self>) {
        self.start_job(request, Job::Commit, cx);
    }

    /// Start drafting a pull request's title and description for the
    /// branch `request.root` is on, as `spec` says. A draft already
    /// running is cancelled first.
    pub fn start_pr(&mut self, request: DraftRequest, spec: PrSpec, cx: &mut Context<Self>) {
        self.start_job(request, Job::PullRequest(spec), cx);
    }

    fn start_job(&mut self, request: DraftRequest, job: Job, cx: &mut Context<Self>) {
        self.cancel(cx);
        self.generation += 1;
        let generation = self.generation;
        self.state = DraftState::Drafting;
        let root = request.root;
        // Detached, not dropped on cancel: a request already sent (a
        // session being created) must still be seen through, so the task
        // can close what it started.
        let pr = matches!(job, Job::PullRequest(_));
        cx.spawn(async move |this, cx| {
            let result = draft(&this, generation, request, job, cx).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.session = None;
                match result {
                    Ok(message) if pr => {
                        this.state = DraftState::Idle;
                        let (title, body) = pr_draft::split_reply(&message);
                        cx.emit(DraftEvent::PrDrafted { root, title, body });
                    }
                    Ok(message) => {
                        this.state = DraftState::Idle;
                        cx.emit(DraftEvent::Drafted { root, message });
                    }
                    Err(err) => this.state = DraftState::Failed(err),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Stop the running draft and close its session. The commit box keeps
    /// what it has.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.state == DraftState::Drafting {
            self.generation += 1;
        }
        // The task closes a session it creates after this; one it made
        // already is closed here.
        if let Some(session) = self.session.take() {
            close(session, cx);
        }
        if matches!(self.state, DraftState::Drafting | DraftState::Failed(_)) {
            self.state = DraftState::Idle;
            cx.notify();
        }
    }
}

/// Close `session` (cancelling its turn), in the background.
fn close(session: SessionId, cx: &App) {
    if let Some(daemon) = Daemon::global(cx) {
        let call = daemon
            .read(cx)
            .request::<agm::Close>(SessionParams { session });
        cx.background_spawn(async move {
            let _ = call.await;
        })
        .detach();
    }
}

/// Call `M` on the daemon.
pub(super) async fn call<M: Method>(
    params: M::Params,
    cx: &mut AsyncApp,
) -> Result<M::Result, String> {
    let call = cx.update(|cx| {
        Daemon::global(cx)
            .filter(|d| d.read(cx).is_connected())
            .map(|d| d.read(cx).request::<M>(params))
    });
    match call {
        Some(call) => call.await.map_err(|e| e.to_string()),
        None => Err("coqod isn't connected".into()),
    }
}

/// Whether draft `generation` still runs.
fn current(this: &WeakEntity<CommitDrafter>, generation: u64, cx: &mut AsyncApp) -> bool {
    this.update(cx, |this, _| this.generation == generation)
        .unwrap_or(false)
}

const CANCELLED: &str = "Cancelled";

async fn draft(
    this: &WeakEntity<CommitDrafter>,
    generation: u64,
    request: DraftRequest,
    job: Job,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    let (prompt, title) = match &job {
        Job::Commit => (staged_prompt(&request, cx).await?, SESSION_TITLE),
        Job::PullRequest(spec) => (
            pr_draft::branch_prompt(&request, spec, cx).await?,
            pr_draft::SESSION_TITLE,
        ),
    };
    if !current(this, generation, cx) {
        return Err(CANCELLED.into());
    }
    let providers = call::<agm::Providers>((), cx)
        .await
        .map_err(|e| format!("Couldn't find an agent: {e}"))?;
    let provider = preferred_provider(&providers)
        .ok_or_else(|| "No agent is available to draft a message".to_owned())?;
    if let Some(why) = cannot_draft(provider) {
        return Err(why);
    }
    let roles = provider.roles.clone();
    let info = call::<agm::Create>(
        CreateSessionParams {
            provider: provider.id.clone(),
            cwd: request.cwd.clone(),
            workspace: None,
            title: Some(title.into()),
            mode: None,
            from: None,
            parent: None,
        },
        cx,
    )
    .await
    .map_err(|e| format!("Couldn't start the agent: {e}"))?;
    let session = info.id;
    let tracked = this
        .update(cx, |this, _| {
            let live = this.generation == generation;
            if live {
                this.session = Some(session.clone());
            }
            live
        })
        .unwrap_or(false);
    if !tracked {
        // Cancelled while the session started.
        let _ = call::<agm::Close>(SessionParams { session }, cx).await;
        return Err(CANCELLED.into());
    }
    let reply = converse(&session, &roles, prompt, cx).await;
    // Whatever happened, the session is done (closing it again after a
    // cancel is harmless).
    let _ = call::<agm::Close>(SessionParams { session }, cx).await;
    if !current(this, generation, cx) {
        return Err(CANCELLED.into());
    }
    let message = clean_reply(&reply?);
    if message.is_empty() {
        return Err(match job {
            Job::Commit => "The agent didn't suggest a message".into(),
            Job::PullRequest(_) => "The agent didn't suggest a description".into(),
        });
    }
    Ok(message)
}

/// Why `provider` can't draft, if it can't: it names no mode that asks
/// before every change.
fn cannot_draft(provider: &ProviderInfo) -> Option<String> {
    provider.roles.asking_mode.is_none().then(|| {
        format!(
            "{} can't draft: it names no mode that asks before every change",
            provider.name
        )
    })
}

/// Set the session up, send `prompt`, and collect the reply.
async fn converse(
    session: &SessionId,
    roles: &ProviderRoles,
    prompt: String,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    let params = || SessionParams {
        session: session.clone(),
    };
    // The provider has started: its modes and config options are in. The
    // mode goes first, as a mode can change the model: the cheap settings
    // are chosen from the options as they are after it. Without the
    // asking mode there is no draft: the session's mode might act without
    // asking, leaving nothing to reject.
    let asking = roles.asking_mode.as_deref().ok_or(NOT_ASKING)?;
    let snapshot = call::<agm::Get>(params(), cx).await?;
    let snapshot = in_mode(session, snapshot, asking, cx).await?;
    for (config_id, value) in cheap_settings(&snapshot.config_options, roles.cheap_model.as_deref())
    {
        let _ = call::<agm::SetConfigOption>(
            agm::SetConfigOptionParams {
                session: session.clone(),
                config_id,
                value,
            },
            cx,
        )
        .await;
    }
    let head = call::<agm::Get>(params(), cx).await?.head;
    let subscribe = cx.update(|cx| {
        Daemon::global(cx).map(|d| d.read(cx).subscribe_since::<agm::Updates>(params(), head))
    });
    let mut updates = match subscribe {
        Some(s) => s.await.map_err(|e| e.to_string())?,
        None => return Err("coqod isn't connected".into()),
    };
    call::<agm::Prompt>(
        agm::PromptParams {
            session: session.clone(),
            content: vec![ContentBlock::text(prompt)],
        },
        cx,
    )
    .await
    .map_err(|e| format!("Couldn't ask the agent: {e}"))?;
    let mut reply = String::new();
    while let Some(update) = updates.next().await {
        let update = update.map_err(|e| e.to_string())?;
        match update.event {
            SessionUpdate::AgentMessageChunk {
                content: ContentBlock::Text { text },
            } => reply.push_str(&text),
            SessionUpdate::PermissionRequested(request) => {
                // No tools: everything the agent needs is in the prompt.
                let _ = call::<agm::RespondPermission>(
                    RespondPermissionParams {
                        session: session.clone(),
                        request_id: request.id,
                        outcome: reject(&request),
                        remember: false,
                    },
                    cx,
                )
                .await;
            }
            SessionUpdate::TurnEnded {
                stop_reason, error, ..
            } => {
                return match stop_reason {
                    StopReason::EndTurn | StopReason::MaxTokens => Ok(reply),
                    StopReason::Cancelled => Err(CANCELLED.into()),
                    _ => Err(error.unwrap_or_else(|| "The agent stopped early".into())),
                };
            }
            SessionUpdate::Closed => return Err(CANCELLED.into()),
            _ => {}
        }
    }
    Err("Lost the agent's reply".into())
}

/// The answer that turns `request` down: a reject option, else cancelling
/// the request.
fn reject(request: &PermissionRequest) -> PermissionOutcome {
    request
        .options
        .iter()
        .find(|o| o.kind == PermissionOptionKind::RejectOnce)
        .or_else(|| {
            request
                .options
                .iter()
                .find(|o| o.kind == PermissionOptionKind::RejectAlways)
        })
        .map_or(PermissionOutcome::Cancelled, |o| {
            PermissionOutcome::Selected {
                option_id: o.id.clone(),
            }
        })
}

/// Put `session` (as `snapshot` has it) in mode `mode`, through its
/// session modes or a `mode` config option, and return the snapshot after.
/// An error if it doesn't offer the mode or doesn't end up in it.
async fn in_mode(
    session: &SessionId,
    snapshot: SessionSnapshot,
    mode: &str,
    cx: &mut AsyncApp,
) -> Result<SessionSnapshot, String> {
    if current_mode(snapshot.modes.as_ref(), &snapshot.config_options) == Some(mode) {
        return Ok(snapshot);
    }
    let change =
        mode_change(snapshot.modes.as_ref(), &snapshot.config_options, mode).ok_or(NOT_ASKING)?;
    // A refused change shows in the snapshot after.
    let _ = match change {
        ModeChange::Mode(mode_id) => {
            call::<agm::SetMode>(
                agm::SetModeParams {
                    session: session.clone(),
                    mode_id,
                },
                cx,
            )
            .await
        }
        ModeChange::ConfigOption { config_id, value } => {
            call::<agm::SetConfigOption>(
                agm::SetConfigOptionParams {
                    session: session.clone(),
                    config_id,
                    value: ConfigValue::Value(value),
                },
                cx,
            )
            .await
        }
    };
    let snapshot = call::<agm::Get>(
        SessionParams {
            session: session.clone(),
        },
        cx,
    )
    .await?;
    if current_mode(snapshot.modes.as_ref(), &snapshot.config_options) == Some(mode) {
        Ok(snapshot)
    } else {
        Err(NOT_ASKING.into())
    }
}

/// The settings that make a draft cheap and quick, for this session only:
/// the provider's cheap model (`cheap_model`, a part of a model's value or
/// name, without case) if the session offers it, else the lowest effort.
pub fn cheap_settings(
    options: &[SessionConfigOption],
    cheap_model: Option<&str>,
) -> Vec<(String, ConfigValue)> {
    let select = |o: &SessionConfigOption| match &o.kind {
        ConfigOptionKind::Select {
            current_value,
            options,
        } => Some((current_value.clone(), options.clone())),
        ConfigOptionKind::Boolean { .. } => None,
    };
    let cheap = cheap_model.map(str::to_lowercase).filter(|c| !c.is_empty());
    let is_cheap = |text: &str| {
        cheap
            .as_deref()
            .is_some_and(|c| text.to_lowercase().contains(c))
    };
    let models = || {
        options
            .iter()
            .filter(|o| o.is(config_category::MODEL) || o.id == "model")
    };
    let model = models().find_map(|o| {
        let (current, values) = select(o)?;
        let cheap = values
            .iter()
            .find(|v| is_cheap(&v.value) || is_cheap(&v.name))?;
        (cheap.value != current).then(|| (o.id.clone(), ConfigValue::Value(cheap.value.clone())))
    });
    let on_cheap = model.is_some()
        || models().any(|o| select(o).is_some_and(|(current, _)| is_cheap(&current)));
    if on_cheap {
        return model.into_iter().collect();
    }
    options
        .iter()
        .filter(|o| o.is(config_category::THOUGHT_LEVEL))
        .find_map(|o| {
            let (current, values) = select(o)?;
            let low = values
                .iter()
                .find(|v| v.value.eq_ignore_ascii_case("low"))
                .or_else(|| values.first())?;
            (low.value != current).then(|| (o.id.clone(), ConfigValue::Value(low.value.clone())))
        })
        .into_iter()
        .collect()
}

/// The prompt for what `request.root` has staged.
async fn staged_prompt(request: &DraftRequest, cx: &mut AsyncApp) -> Result<String, String> {
    let head = || DiffSide::Rev("HEAD".into());
    let files = call::<gm::DiffFiles>(
        gm::DiffFilesParams {
            workspace: request.workspace.clone(),
            root: request.root,
            base: head(),
            head: DiffSide::Index,
        },
        cx,
    )
    .await
    .map_err(|e| format!("Couldn't read the staged changes: {e}"))?
    .files;
    if files.is_empty() {
        return Err("Nothing is staged".into());
    }
    let diffs = collect_diffs(request, &files, head(), DiffSide::Index, cx).await;
    let commits: Vec<String> = call::<gm::Log>(
        gm::LogParams {
            workspace: request.workspace.clone(),
            root: request.root,
            revs: Vec::new(),
            hide: Vec::new(),
            skip: 0,
            limit: Some(RECENT_COMMITS),
            path: None,
            lines: None,
            search: None,
        },
        cx,
    )
    .await
    // A first commit has no history to match.
    .map(|log| log.commits.into_iter().map(|c| c.summary).collect())
    .unwrap_or_default();
    let instructions = cx.update(|cx| {
        crate::settings::get(cx)
            .value("git.commit_message_prompt", Some(&request.workspace))
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    });
    Ok(prompt(&instructions, &files, &diffs, &commits))
}

/// The words sent to the agent.
///
/// `instructions` is how the message should be written (the
/// `git.commit_message_prompt` setting); blank means the built-in guidance.
pub fn prompt(
    instructions: &str,
    files: &[ChangedFile],
    diffs: &[String],
    commits: &[String],
) -> String {
    let instructions = match instructions.trim() {
        "" => DEFAULT_COMMIT_MESSAGE_PROMPT,
        custom => custom,
    };
    let mut out = format!(
        "Write a commit message for the staged changes below.\n\n\
         Reply with the commit message only: no preamble, no explanation, no code fences.\n\n\
         {instructions}\n\n\
         Don't use any tools and don't change any files: everything you need is here.\n",
    );
    if !commits.is_empty() {
        out.push_str("\nRecent commits, newest first:\n");
        for subject in commits {
            out.push_str(&format!("- {subject}\n"));
        }
    }
    push_changes(&mut out, "Staged files", "The staged diff", files, diffs);
    out
}

/// The diffs of `files` from `base` to `head`, as a prompt carries them:
/// at most [`MAX_DIFF_FILES`] files, each cut at [`MAX_FILE_CHARS`], and
/// [`MAX_DIFF_CHARS`] in all. A file whose diff can't be read is left out.
pub(super) async fn collect_diffs(
    request: &DraftRequest,
    files: &[ChangedFile],
    base: DiffSide,
    head: DiffSide,
    cx: &mut AsyncApp,
) -> Vec<String> {
    let mut diffs = Vec::new();
    let mut budget = MAX_DIFF_CHARS;
    for file in files.iter().take(MAX_DIFF_FILES) {
        if budget == 0 {
            break;
        }
        let diff = call::<gm::Diff>(
            gm::DiffParams {
                workspace: request.workspace.clone(),
                root: request.root,
                path: file.path.clone(),
                orig_path: file.orig_path.clone(),
                base: base.clone(),
                head: head.clone(),
                context: None,
            },
            cx,
        )
        .await;
        let Ok(diff) = diff else { continue };
        let text = capped(&unified(&diff), MAX_FILE_CHARS.min(budget));
        budget = budget.saturating_sub(text.len());
        diffs.push(text);
    }
    diffs
}

/// The changed files under `files_label` ("Staged files (2, +5 −1):", at
/// most [`MAX_LISTED_FILES`] of them), then `diffs` in a ```diff block
/// under `diff_label`, saying when files were left out.
pub(super) fn push_changes(
    out: &mut String,
    files_label: &str,
    diff_label: &str,
    files: &[ChangedFile],
    diffs: &[String],
) {
    let (adds, dels) = files
        .iter()
        .fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
    out.push_str(&format!(
        "\n{files_label} ({}, +{adds} −{dels}):\n",
        files.len()
    ));
    for f in files.iter().take(MAX_LISTED_FILES) {
        let path = match &f.orig_path {
            Some(orig) => format!("{orig} → {}", f.path),
            None => f.path.clone(),
        };
        out.push_str(&format!(
            "- {path} ({}, +{} −{})\n",
            change_word(f.change),
            f.additions,
            f.deletions
        ));
    }
    if files.len() > MAX_LISTED_FILES {
        out.push_str(&format!(
            "- … and {} more\n",
            files.len() - MAX_LISTED_FILES
        ));
    }
    out.push('\n');
    out.push_str(diff_label);
    if diffs.len() < files.len() {
        out.push_str(&format!(
            " (the first {} files; the rest left out for length)",
            diffs.len()
        ));
    }
    out.push_str(":\n\n```diff\n");
    for d in diffs {
        out.push_str(d);
        if !d.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str("```\n");
}

fn change_word(change: gm::FileChange) -> &'static str {
    match change {
        gm::FileChange::Added => "added",
        gm::FileChange::Modified => "modified",
        gm::FileChange::Deleted => "deleted",
        gm::FileChange::TypeChanged => "type changed",
        gm::FileChange::Untracked => "untracked",
        gm::FileChange::Renamed => "renamed",
    }
}

/// `diff` as `git diff` prints it.
pub fn unified(diff: &FileDiff) -> String {
    let from = diff.orig_path.as_deref().unwrap_or(&diff.path);
    let mut out = format!("diff --git a/{from} b/{}\n", diff.path);
    if from != diff.path {
        out.push_str(&format!("rename from {from}\nrename to {}\n", diff.path));
    }
    if diff.binary {
        out.push_str(&format!("Binary file {} changed\n", diff.path));
        return out;
    }
    if diff.hunks.is_empty() && from != diff.path {
        return out;
    }
    let old = if diff.old.is_some() {
        format!("a/{from}")
    } else {
        "/dev/null".into()
    };
    let new = if diff.new.is_some() {
        format!("b/{}", diff.path)
    } else {
        "/dev/null".into()
    };
    out.push_str(&format!("--- {old}\n+++ {new}\n"));
    for hunk in &diff.hunks {
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@",
            hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
        ));
        if let Some(section) = hunk.section.as_deref().filter(|s| !s.is_empty()) {
            out.push(' ');
            out.push_str(section);
        }
        out.push('\n');
        for line in &hunk.lines {
            out.push(match line.kind {
                LineKind::Context => ' ',
                LineKind::Added => '+',
                LineKind::Removed => '-',
            });
            out.push_str(&line.text);
            out.push('\n');
            if !line.newline {
                out.push_str("\\ No newline at end of file\n");
            }
        }
    }
    out
}

/// `text` cut to about `max` bytes at a line end, saying so.
pub(super) fn capped(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let cut = text[..end].rfind('\n').map_or(end, |i| i + 1);
    format!("{}… (cut for length)\n", &text[..cut])
}

/// The commit message in an agent's reply: trimmed, out of a code fence or
/// quotes if it came in one.
pub fn clean_reply(reply: &str) -> String {
    let mut text = reply.trim();
    if let Some(rest) = text.strip_prefix("```") {
        // Skip the fence's info string.
        let rest = rest.split_once('\n').map_or("", |(_, body)| body);
        text = rest.trim_end().strip_suffix("```").unwrap_or(rest).trim();
    }
    if !text.contains('\n') {
        for quote in ['`', '"'] {
            if let Some(inner) = text.strip_prefix(quote).and_then(|t| t.strip_suffix(quote)) {
                text = inner.trim();
            }
        }
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::{
        agents::ConfigOptionValue,
        git::{DiffLine, FileChange, FileSide, Hunk},
    };

    use super::*;

    fn select(id: &str, category: &str, current: &str, values: &[&str]) -> SessionConfigOption {
        SessionConfigOption {
            id: id.into(),
            name: id.into(),
            description: None,
            category: Some(category.into()),
            kind: ConfigOptionKind::Select {
                current_value: current.into(),
                options: values
                    .iter()
                    .map(|v| ConfigOptionValue {
                        value: (*v).into(),
                        name: v.to_uppercase(),
                        description: None,
                        group: None,
                    })
                    .collect(),
            },
        }
    }

    #[test]
    fn cheap_settings_prefer_the_named_cheap_model_then_low_effort() {
        let model = |current| {
            select(
                "model",
                config_category::MODEL,
                current,
                &["default", "opus", "claude-haiku-4-5"],
            )
        };
        let effort = select(
            "effort",
            config_category::THOUGHT_LEVEL,
            "high",
            &["low", "medium", "high"],
        );
        let haiku = Some("Haiku");
        assert_eq!(
            cheap_settings(&[model("opus"), effort.clone()], haiku),
            [(
                "model".to_owned(),
                ConfigValue::Value("claude-haiku-4-5".into())
            )]
        );
        // Already on it: nothing to change.
        assert!(cheap_settings(&[model("claude-haiku-4-5"), effort.clone()], haiku).is_empty());
        // The session doesn't offer it, or the provider names none: the
        // lowest effort.
        let low = [("effort".to_owned(), ConfigValue::Value("low".into()))];
        let no_haiku = select("model", config_category::MODEL, "opus", &["opus", "sonnet"]);
        assert_eq!(cheap_settings(&[no_haiku, effort.clone()], haiku), low);
        assert_eq!(cheap_settings(&[model("opus"), effort], None), low);
        assert!(cheap_settings(&[], haiku).is_empty());
    }

    #[test]
    fn a_diff_reads_like_git_diff() {
        let line = |kind, text: &str, newline| DiffLine {
            kind,
            old_line: None,
            new_line: None,
            text: text.into(),
            newline,
        };
        let side = Some(FileSide {
            mode: 0o100_644,
            oid: Some("0".repeat(40)),
        });
        let diff = FileDiff {
            path: "src/lib.rs".into(),
            orig_path: None,
            old: side.clone(),
            new: side,
            binary: false,
            additions: 1,
            deletions: 1,
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: 2,
                new_start: 1,
                new_lines: 2,
                section: Some("fn f()".into()),
                lines: vec![
                    line(LineKind::Context, "fn f() {", true),
                    line(LineKind::Removed, "}", true),
                    line(LineKind::Added, "}", false),
                ],
            }],
        };
        assert_eq!(
            unified(&diff),
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n\
             @@ -1,2 +1,2 @@ fn f()\n fn f() {\n-}\n+}\n\\ No newline at end of file\n"
        );
        let added = FileDiff {
            old: None,
            hunks: Vec::new(),
            ..diff
        };
        assert!(unified(&added).contains("--- /dev/null\n+++ b/src/lib.rs\n"));
    }

    #[test]
    fn the_prompt_lists_files_commits_and_the_capped_diff() {
        let files = vec![ChangedFile {
            orig_path: None,
            path: "README.md".into(),
            change: FileChange::Modified,
            additions: 2,
            deletions: 0,
            binary: false,
        }];
        // A blank instruction is the built-in guidance.
        let text = prompt(
            "  \n",
            &files,
            &["+more".into()],
            &["feat(ui): a thing".into()],
        );
        assert!(text.contains(DEFAULT_COMMIT_MESSAGE_PROMPT));
        assert!(text.contains("Conventional Commits"));
        assert!(text.contains("Don't use any tools"));
        assert!(text.contains("- feat(ui): a thing\n"));
        assert!(text.contains("- README.md (modified, +2 −0)\n"));
        assert!(text.contains("```diff\n+more\n```"));

        let long = "x\n".repeat(10_000);
        let cut = capped(&long, 100);
        assert!(
            cut.len() < 140 && cut.ends_with("(cut for length)\n"),
            "{cut}"
        );
    }

    #[test]
    fn custom_instructions_replace_the_default_and_the_fixed_rules_stay() {
        let text = prompt("Write in Swedish.\nPrefix a ticket.", &[], &[], &[]);
        assert!(text.contains("Write in Swedish.\nPrefix a ticket."));
        assert!(!text.contains("Conventional Commits"));
        assert!(text.contains("Write a commit message for the staged changes below."));
        assert!(text.contains("Reply with the commit message only"));
        assert!(text.contains("Don't use any tools and don't change any files"));
        assert!(text.contains("Staged files (0"));
    }

    #[test]
    fn replies_lose_fences_and_quotes() {
        assert_eq!(clean_reply("  feat: a\n\nbody\n"), "feat: a\n\nbody");
        assert_eq!(clean_reply("```\nfix(x): y\n```"), "fix(x): y");
        assert_eq!(
            clean_reply("```text\nfix(x): y\n\nmore\n```\n"),
            "fix(x): y\n\nmore"
        );
        assert_eq!(clean_reply("`docs: z`"), "docs: z");
        assert_eq!(clean_reply("\"docs: z\""), "docs: z");
    }
}
