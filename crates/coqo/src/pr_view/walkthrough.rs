// SPDX-License-Identifier: Apache-2.0

//! The PR view's **Walkthrough** tab (PLAN §7.6 and §7.8, issue #109,
//! board 5's tab with board 3's player in it).
//!
//! The first time the tab shows (or "Open walkthrough" in the header is
//! pressed), the daemon says whether the change request has a walkthrough
//! (`prs/walkthrough`):
//!
//! - **Stored** (published in Coqo for this change request): the existing
//!   player ([`WalkthroughPlayer`]) plays it in the tab, in the change
//!   request's worktree, so its anchors land on the head's lines. Made for
//!   an older head, it says so ("Made for an older version of this PR ·
//!   Regenerate") and still plays, the player flagging anchors whose code
//!   moved.
//! - **Committed** in the change request (`.coqo/walkthroughs/`): "Play"
//!   checks the change request out (`prs/checkout`, reason `walkthrough`),
//!   stores the file in the worktree (`prs/importWalkthrough`) and plays it.
//! - **Attached** to the change request as a comment (the author's Coqo
//!   posted it, ADR 0020): the same as committed, "Play walkthrough" checks
//!   the change request out and stores it in the worktree.
//! - **None:** "Generate a walkthrough" checks the change request out
//!   ("Checking out #123 locally…"), starts an agent session there with the
//!   user's default agent, asks it to walk through the change ([`prompt`]:
//!   scope `pr`, the merge base to the head; the provider's walkthrough
//!   command when it has one, else the method in words), shows the session's progress with a
//!   link to its chat, and plays the walkthrough when it is published
//!   (`walkthroughs/changes`).
//!
//! **Not cloned** (`PR_NOT_CLONED`): "Clone owner/repo…" asks for a folder,
//! clones with the user's own git (`git/clone`), opens it as a project, and
//! carries on with what was asked. Above the player, the coverage guard's
//! "n of m hunks covered" is for the change request's diff.

use coqo_protocol::Method;
use coqo_protocol::methods::{
    agents::{
        self as agm, AgentState, AvailableCommand, ContentBlock, CreateSessionParams, PromptParams,
        ProviderRoles, SessionId, SessionInfo, SessionParams,
    },
    codes,
    git::{CloneParams, CloneRepo},
    inbox::CloneUrls,
    pr_walkthrough::{FindResult, FindWalkthrough, ImportParams, ImportWalkthrough, PrWalkthrough},
    pr_worktree::{self as pw, CheckoutParams, CheckoutReason, LocalState},
    prs::{ChangeRef, PrParams},
    walkthroughs::{self as wtm, ChangeKind, ChangesParams, WalkthroughCoverage, WalkthroughId},
    workspace::{self as wsm, OpenParams, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, AsyncApp, Context, Div, Entity, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
        SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Task, WeakEntity,
        Window, base::ObservedElement, div, px,
    },
    widgets::{Icon, TestSupportExt as _, icon, raised},
};

use crate::{
    chat,
    daemon::{Daemon, DaemonError, EventStream},
    inbox::Inbox,
    shell::Shell,
    walkthrough::player::WalkthroughPlayer,
};

/// The root element of the tab.
pub const ROOT: &str = "pr-walkthrough";

/// What the tab shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Not looked for yet: the tab has not been shown.
    Unlooked,
    /// `prs/walkthrough` is on its way.
    Looking,
    /// What was found, with what to do about it: generate one (none), or
    /// play the committed one.
    Offer,
    /// Something is under way: "Checking out #123 locally…".
    Busy(String),
    /// The repository is not cloned: offer to clone it.
    NotCloned,
    /// The agent is writing it.
    Generating,
    /// The agent's turn ended and nothing was published.
    Unpublished,
    /// The player plays it.
    Playing,
    /// What went wrong.
    Failed(String),
}

/// What to do once the repository is cloned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Generate,
    PlayCommitted,
}

/// The session writing the walkthrough.
#[derive(Clone, Debug)]
pub struct Writer {
    /// The session.
    pub session: SessionId,
    /// Its workspace: the change request's worktree.
    #[cfg_attr(not(test), allow(dead_code))]
    pub workspace: WorkspaceId,
    /// The agent's name: "Claude".
    pub agent: String,
    /// Its latest info, from `sessions/changes`.
    pub info: Option<SessionInfo>,
    /// The agent has been working (so idle again means its turn ended).
    worked: bool,
}

/// The tab. See the module docs.
pub struct PrWalkthroughPanel {
    id: ChangeRef,
    title: String,
    clone_urls: CloneUrls,
    stage: Stage,
    found: Option<FindResult>,
    /// The walkthrough playing, and whether its change request has moved
    /// on since it was made.
    playing: Option<(WorkspaceId, WalkthroughId, bool)>,
    /// The player, made at the next render (it needs the window).
    player: Option<Entity<WalkthroughPlayer>>,
    writer: Option<Writer>,
    /// "Open walkthrough" was pressed: play a committed one as soon as it
    /// is found.
    play_committed: bool,
    after_clone: Next,
    _task: Option<Task<()>>,
    _published: Option<Task<()>>,
    _session: Option<Task<()>>,
}

impl std::fmt::Debug for PrWalkthroughPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrWalkthroughPanel")
            .field("id", &self.id)
            .field("stage", &self.stage)
            .finish_non_exhaustive()
    }
}

/// The prompt that asks the agent to walk through change request `id`
/// (titled `title`) in its worktree: scope `pr`, from the merge base to the
/// head, both as commits (the merge base is an ancestor of the fetched
/// head, so it is always there, and the guard's diff is then the host's).
/// With `command` (the provider's walkthrough command, [`walkthrough_command`])
/// it runs that; otherwise it says the method in words, so an agent with
/// no skill for it can follow it with the `coqo-editor` tools (#641).
pub fn prompt(
    id: &ChangeRef,
    title: &str,
    merge_base: &str,
    head: &str,
    command: Option<&str>,
) -> String {
    let what = format!(
        "pull request {}/{}#{} \"{title}\": use scope `pr` with base {merge_base} (the merge base) and head {head}. \
         This folder is checked out at the head, so anchor the lines as they are here, \
         and cover every hunk of `git diff -U0 {merge_base} {head}`.",
        id.repo.owner, id.repo.name, id.number,
    );
    match command {
        Some(command) => format!("/{command} {what}"),
        None => format!(
            "Write a code walkthrough of {what}\n\n{}",
            WALKTHROUGH_METHOD.replace("{schema}", wtm::SCHEMA_URI)
        ),
    }
}

/// How to write a walkthrough, for an agent that has no command or skill
/// for it: the essentials of Coqo's walkthrough skill.
const WALKTHROUGH_METHOD: &str = "\
Publish it with the coqo-editor MCP tool publish_walkthrough (its input schema is also the MCP resource {schema}). How:
1. List the changed hunks with the `git diff -U0` above. In `@@ -a,b +c,d @@`, lines c to c+d-1 are the hunk in the file as it is now.
2. Group the hunks into steps in the order a reader follows the code: the entry point, then the flow, the data model, the logic, the edge cases and the tests (kinds entry_point, flow, data_model, logic, edge_case, test; config and migration right before the step that needs them). One idea per step; most changes need 3 to 8.
3. Each step has an id, a kind, a title, `what` the code does now, `why` it is built this way, its `risks` (severity low, med or high, and the text) and `anchors`: path, 1-based start_line and end_line in the file as it is now, and `text`, one distinctive line from that range.
4. Every hunk overlaps a step's anchor or is listed in trivial_hunks with path, lines and a reason (formatting, imports, renames, generated files).
5. Call publish_walkthrough with title, summary (two to five sentences), scope, steps and trivial_hunks. If it refuses, fix every problem it lists and call it again; if the result starts with COVERAGE INCOMPLETE, cover the hunks it lists and publish again with the same title and scope. Never drop a step or a hunk to get it accepted.
6. Then tell the user in one or two sentences: Coqo shows the walkthrough.";

/// The walkthrough command to use: the provider's
/// ([`ProviderRoles::walkthrough_command`]), when the session advertises it
/// or hasn't sent its commands yet.
pub fn walkthrough_command<'a>(
    roles: &'a ProviderRoles,
    commands: &[AvailableCommand],
) -> Option<&'a str> {
    let command = roles.walkthrough_command.as_deref()?;
    (commands.is_empty() || commands.iter().any(|c| c.name == command)).then_some(command)
}

/// "12 of 14 hunks covered", or why coverage was not checked.
pub fn coverage_label(c: &WalkthroughCoverage) -> String {
    match &c.unavailable {
        Some(_) => "Coverage not checked".to_owned(),
        None => format!("{} of {} hunks covered", c.covered + c.trivial, c.total),
    }
}

pub(super) async fn call<M: Method>(
    params: M::Params,
    cx: &mut AsyncApp,
) -> Result<M::Result, DaemonError>
where
    M::Params: Send + 'static,
    M::Result: Send + 'static,
{
    let call = cx.update(|cx| {
        Daemon::global(cx)
            .filter(|d| d.read(cx).is_connected())
            .map(|d| d.read(cx).request::<M>(params))
    });
    match call {
        Some(call) => call.await,
        None => Err(DaemonError::NotConnected),
    }
}

/// What a failure says.
pub(super) fn failure(e: &DaemonError) -> String {
    match e {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        DaemonError::Rpc(e) => e.message.clone(),
        DaemonError::Protocol(m) => m.clone(),
    }
}

impl PrWalkthroughPanel {
    /// The tab of change request `id`. Nothing is asked until it shows.
    pub fn new(id: ChangeRef) -> Self {
        Self {
            id,
            title: String::new(),
            clone_urls: CloneUrls::default(),
            stage: Stage::Unlooked,
            found: None,
            playing: None,
            player: None,
            writer: None,
            play_committed: false,
            after_clone: Next::Generate,
            _task: None,
            _published: None,
            _session: None,
        }
    }

    /// The change request's title and where it clones from, once its
    /// header is in.
    pub fn set_change(&mut self, title: &str, clone_urls: &CloneUrls) {
        title.clone_into(&mut self.title);
        self.clone_urls = clone_urls.clone();
    }

    #[cfg(test)]
    pub fn stage(&self) -> &Stage {
        &self.stage
    }

    #[cfg(test)]
    pub fn player(&self) -> Option<&Entity<WalkthroughPlayer>> {
        self.player.as_ref()
    }

    #[cfg(test)]
    pub fn writer(&self) -> Option<&Writer> {
        self.writer.as_ref()
    }

    /// The tab is shown: look for the walkthrough the first time.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        if self.stage == Stage::Unlooked {
            self.look(cx);
        }
    }

    /// "Open walkthrough": play it (a committed one too), or offer to
    /// generate one.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.play_committed = true;
        match &self.stage {
            Stage::Unlooked | Stage::Failed(_) => self.look(cx),
            Stage::Offer
                if matches!(
                    self.found.as_ref().map(|f| &f.walkthrough),
                    Some(PrWalkthrough::Committed { .. } | PrWalkthrough::Attached { .. })
                ) =>
            {
                self.play_committed(cx)
            }
            _ => {}
        }
    }

    fn set_stage(&mut self, stage: Stage, cx: &mut Context<Self>) {
        self.stage = stage;
        cx.notify();
    }

    /// Ask the daemon for the change request's walkthrough.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        self.set_stage(Stage::Looking, cx);
        let id = self.id.clone();
        self._task = Some(cx.spawn(async move |this, cx| {
            let found = call::<FindWalkthrough>(PrParams { id }, cx).await;
            this.update(cx, |this, cx| match found {
                Ok(found) => this.found_it(found, cx),
                Err(e) => this.set_stage(Stage::Failed(failure(&e)), cx),
            })
            .ok();
        }));
    }

    fn found_it(&mut self, found: FindResult, cx: &mut Context<Self>) {
        let walkthrough = found.walkthrough.clone();
        self.found = Some(found);
        match walkthrough {
            PrWalkthrough::Stored {
                id,
                workspace,
                outdated,
                ..
            } => self.play(workspace, id, outdated, cx),
            PrWalkthrough::Committed { .. } | PrWalkthrough::Attached { .. }
                if self.play_committed =>
            {
                self.play_committed(cx)
            }
            PrWalkthrough::Committed { .. }
            | PrWalkthrough::Attached { .. }
            | PrWalkthrough::None => self.set_stage(Stage::Offer, cx),
        }
    }

    /// Play walkthrough `id` of `workspace` in the tab.
    fn play(
        &mut self,
        workspace: WorkspaceId,
        id: WalkthroughId,
        outdated: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .playing
            .as_ref()
            .is_none_or(|(w, i, _)| *w != workspace || *i != id)
        {
            self.player = None;
        }
        self.playing = Some((workspace, id, outdated));
        self._published = None;
        self._session = None;
        self.set_stage(Stage::Playing, cx);
    }

    /// Check the change request out for its walkthrough (#108), and bring
    /// it up to the head when it is behind. `Ok(None)`: not cloned.
    async fn checkout(
        id: &ChangeRef,
        this: &WeakEntity<Self>,
        cx: &mut AsyncApp,
    ) -> Result<Option<pw::PrWorktree>, String> {
        let number = id.number;
        this.update(cx, |this, cx| {
            this.set_stage(Stage::Busy(format!("Checking out #{number} locally…")), cx)
        })
        .ok();
        let checkout = call::<pw::Checkout>(
            CheckoutParams {
                id: id.clone(),
                reason: Some(CheckoutReason::Walkthrough),
            },
            cx,
        )
        .await;
        let worktree = match checkout {
            Ok(done) => done.worktree,
            Err(e) if e.code() == Some(codes::PR_NOT_CLONED) => return Ok(None),
            Err(e) => return Err(format!("Couldn't check #{number} out: {}", failure(&e))),
        };
        let state = call::<pw::LocalStateOf>(pw::PrParams { id: id.clone() }, cx).await;
        if matches!(state, Ok(LocalState::Behind { .. })) {
            this.update(cx, |this, cx| {
                this.set_stage(Stage::Busy(format!("Updating #{number} locally…")), cx)
            })
            .ok();
            call::<pw::UpdateWorktree>(pw::PrParams { id: id.clone() }, cx)
                .await
                .map_err(|e| format!("Couldn't update #{number}: {}", failure(&e)))?;
        }
        Ok(Some(worktree))
    }

    /// "Generate a walkthrough" (and "Regenerate").
    pub fn generate(&mut self, cx: &mut Context<Self>) {
        self.after_clone = Next::Generate;
        let id = self.id.clone();
        let title = self.title.clone();
        let revisions = self
            .found
            .as_ref()
            .map(|f| (f.merge_base.clone(), f.head_sha.clone()));
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = async {
                // The merge base and head as the host has them now.
                let (merge_base, head) = match revisions {
                    Some(r) => r,
                    None => {
                        let f = call::<FindWalkthrough>(PrParams { id: id.clone() }, cx)
                            .await
                            .map_err(|e| failure(&e))?;
                        (f.merge_base, f.head_sha)
                    }
                };
                let Some(worktree) = Self::checkout(&id, &this, cx).await? else {
                    return Ok(None);
                };
                this.update(cx, |this, cx| {
                    this.set_stage(Stage::Busy("Starting the agent…".into()), cx)
                })
                .ok();
                let providers = call::<agm::Providers>((), cx)
                    .await
                    .map_err(|e| failure(&e))?;
                let preferred = cx.update(|cx| crate::settings::get(cx).default_agent());
                let provider = chat::preferred_provider(&providers, &preferred)
                    .cloned()
                    .ok_or_else(|| "No agent is available to write it".to_owned())?;
                let info = call::<agm::Create>(
                    CreateSessionParams {
                        provider: provider.id.clone(),
                        cwd: worktree.path.clone(),
                        workspace: Some(worktree.workspace.0.clone()),
                        title: Some(format!("Walkthrough of #{}", id.number)),
                        mode: None,
                        from: None,
                    },
                    cx,
                )
                .await
                .map_err(|e| format!("Couldn't start {}: {}", provider.name, failure(&e)))?;
                Ok(Some((worktree, provider, info, merge_base, head)))
            }
            .await;
            let (worktree, provider, info, merge_base, head) = match result {
                Ok(Some(started)) => started,
                Ok(None) => {
                    this.update(cx, |this, cx| this.set_stage(Stage::NotCloned, cx))
                        .ok();
                    return;
                }
                Err(e) => {
                    this.update(cx, |this, cx| this.set_stage(Stage::Failed(e), cx))
                        .ok();
                    return;
                }
            };
            let session = info.id.clone();
            // Follow before asking, so the publication is not missed.
            let feeds = cx.update(|cx| {
                Daemon::global(cx).map(|d| {
                    let d = d.read(cx);
                    (
                        d.subscribe::<wtm::Changes>(ChangesParams {
                            workspace: Some(worktree.workspace.clone()),
                        }),
                        d.subscribe::<agm::Changes>(agm::ChangesParams {
                            workspace: Some(worktree.workspace.0.clone()),
                        }),
                    )
                })
            });
            let Some((walkthroughs, sessions)) = feeds else {
                return;
            };
            let (walkthroughs, sessions) = futures::join!(walkthroughs, sessions);
            let (Ok(walkthroughs), Ok(sessions)) = (walkthroughs, sessions) else {
                this.update(cx, |this, cx| {
                    this.set_stage(Stage::Failed("Lost the connection to coqod".into()), cx)
                })
                .ok();
                return;
            };
            let followed = this.update(cx, |this, cx| {
                this.writer = Some(Writer {
                    session: session.clone(),
                    workspace: worktree.workspace.clone(),
                    agent: provider.name.clone(),
                    info: Some(info),
                    worked: false,
                });
                this.follow_writer(walkthroughs, sessions, cx);
            });
            if followed.is_err() {
                return;
            }
            // What the session advertises decides the command.
            let commands = call::<agm::Get>(
                SessionParams {
                    session: session.clone(),
                },
                cx,
            )
            .await
            .map(|s| s.available_commands)
            .unwrap_or_default();
            let command = walkthrough_command(&provider.roles, &commands);
            let text = prompt(&id, &title, &merge_base, &head, command);
            let asked = call::<agm::Prompt>(
                PromptParams {
                    session,
                    content: vec![ContentBlock::text(text)],
                },
                cx,
            )
            .await;
            this.update(cx, |this, cx| match asked {
                Ok(_) => {
                    if this.stage != Stage::Playing {
                        this.set_stage(Stage::Generating, cx);
                    }
                }
                Err(e) => this.set_stage(
                    Stage::Failed(format!("Couldn't ask {}: {}", provider.name, failure(&e))),
                    cx,
                ),
            })
            .ok();
        }));
    }

    /// Follow the writer's session (`sessions`) and the walkthroughs of its
    /// workspace (`walkthroughs`): play the one it publishes.
    fn follow_writer(
        &mut self,
        mut walkthroughs: EventStream<wtm::WalkthroughChange>,
        mut sessions: EventStream<SessionInfo>,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.writer.as_ref().map(|w| w.session.clone()) else {
            return;
        };
        let ours = session.clone();
        self._published = Some(cx.spawn(async move |this, cx| {
            while let Some(Ok(change)) = walkthroughs.next().await {
                let mine = change.summary.as_ref().is_some_and(|s| s.session == ours);
                if mine && matches!(change.kind, ChangeKind::Published | ChangeKind::Updated) {
                    this.update(cx, |this, cx| {
                        this.play(change.workspace.clone(), change.id.clone(), false, cx);
                    })
                    .ok();
                    return;
                }
            }
        }));
        self._session = Some(cx.spawn(async move |this, cx| {
            while let Some(Ok(info)) = sessions.next().await {
                if info.id != session {
                    continue;
                }
                if this
                    .update(cx, |this, cx| this.session_changed(info, cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    fn session_changed(&mut self, info: SessionInfo, cx: &mut Context<Self>) {
        let Some(writer) = &mut self.writer else {
            return;
        };
        let working = info.state == AgentState::Working;
        let ended = (writer.worked && !working && !info.state.needs_attention())
            || info.closed
            || info.state == AgentState::Error;
        writer.worked |= working;
        writer.info = Some(info);
        if ended && self.stage == Stage::Generating {
            self.stage = Stage::Unpublished;
        }
        cx.notify();
    }

    /// Play the committed (or attached) walkthrough: check out, store it
    /// there, play.
    pub fn play_committed(&mut self, cx: &mut Context<Self>) {
        self.after_clone = Next::PlayCommitted;
        let path = match self.found.as_ref().map(|f| f.walkthrough.clone()) {
            Some(PrWalkthrough::Committed { path, .. }) => path,
            Some(PrWalkthrough::Attached { comment_url, .. }) => comment_url,
            _ => return,
        };
        let id = self.id.clone();
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = async {
                if Self::checkout(&id, &this, cx).await?.is_none() {
                    return Ok(None);
                }
                this.update(cx, |this, cx| {
                    this.set_stage(Stage::Busy("Loading the walkthrough…".into()), cx)
                })
                .ok();
                call::<ImportWalkthrough>(ImportParams { id, path }, cx)
                    .await
                    .map(Some)
                    .map_err(|e| format!("Couldn't load the walkthrough: {}", failure(&e)))
            }
            .await;
            this.update(cx, |this, cx| match result {
                Ok(Some(imported)) => this.play(imported.workspace, imported.id, false, cx),
                Ok(None) => this.set_stage(Stage::NotCloned, cx),
                Err(e) => this.set_stage(Stage::Failed(e), cx),
            })
            .ok();
        }));
    }

    /// "Clone owner/repo…": a folder, then `git/clone` into it, then on
    /// with what was asked.
    pub fn pick_clone_folder(&mut self, cx: &mut Context<Self>) {
        let repo = self.id.repo.to_string();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(format!("Clone {repo} here").into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(parent) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.clone_into(parent, cx)).ok();
            }
        })
        .detach();
    }

    /// Clone the repository into `parent/<name>`, open it as a project,
    /// then carry on.
    pub fn clone_into(&mut self, parent: std::path::PathBuf, cx: &mut Context<Self>) {
        let urls = if self.clone_urls.https.is_some() || self.clone_urls.ssh.is_some() {
            self.clone_urls.clone()
        } else {
            Inbox::global(cx)
                .and_then(|i| i.read(cx).row(&self.id).map(|r| r.clone_urls.clone()))
                .unwrap_or_default()
        };
        let (url, ssh_url) = match (urls.https, urls.ssh) {
            (Some(https), ssh) => (https, ssh),
            (None, Some(ssh)) => (ssh, None),
            (None, None) => {
                self.set_stage(
                    Stage::Failed("The host gave no URL to clone it from".into()),
                    cx,
                );
                return;
            }
        };
        let repo = self.id.repo.to_string();
        let dest = parent.join(&self.id.repo.name);
        let params = CloneParams {
            url,
            ssh_url,
            dest: dest.to_string_lossy().into_owned(),
            name: Some(repo.clone()),
        };
        self.set_stage(Stage::Busy(format!("Cloning {repo}…")), cx);
        let next = self.after_clone;
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = async {
                let done = call::<CloneRepo>(params, cx)
                    .await
                    .map_err(|e| format!("Couldn't clone {repo}: {}", failure(&e)))?;
                call::<wsm::Open>(
                    OpenParams {
                        path: Some(done.path),
                        name: Some(repo.clone()),
                        ..OpenParams::default()
                    },
                    cx,
                )
                .await
                .map_err(|e| format!("Couldn't open {repo}: {}", failure(&e)))
            }
            .await;
            this.update(cx, |this, cx| match result {
                Ok(_) => match next {
                    Next::Generate => this.generate(cx),
                    Next::PlayCommitted => this.play_committed(cx),
                },
                Err(e) => this.set_stage(Stage::Failed(e), cx),
            })
            .ok();
        }));
    }

    /// The session's chat.
    fn open_chat(&self, window: &mut Window, cx: &mut App) {
        let Some(writer) = &self.writer else { return };
        let Some(shell) = Shell::of_window(window.window_handle(), cx) else {
            return;
        };
        let dock = shell.read(cx).dock().downgrade();
        chat::open_session(dock, writer.session.clone(), window, cx);
    }

    /// Make the player once something plays.
    fn ensure_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.player.is_some() || self.stage != Stage::Playing {
            return;
        }
        let Some((workspace, id, _)) = self.playing.clone() else {
            return;
        };
        let player = cx.new(|cx| {
            let mut player = WalkthroughPlayer::new(workspace, id, None, window, cx);
            player.start_at(None, window, cx);
            player
        });
        cx.observe(&player, |_, _, cx| cx.notify()).detach();
        self.player = Some(player);
    }
}

// ---- rendering ------------------------------------------------------------------

pub(super) fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    primary: bool,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let p = &cx.tokens().palette;
    let base = div()
        .px(px(12.))
        .py(px(7.))
        .rounded(px(10.))
        .text_size(px(12.))
        .cursor_pointer();
    let base = if primary {
        raised(base, cx)
            .text_color(p.text.hsla())
            .font_weight(FontWeight::SEMIBOLD)
    } else {
        base.border_1()
            .border_color(p.border.hsla())
            .text_color(p.text_muted.hsla())
    };
    base.id(id).test_support().flex_none().child(label.into())
}

pub(super) fn link(
    id: &'static str,
    label: impl Into<SharedString>,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let p = &cx.tokens().palette;
    div()
        .id(id)
        .test_support()
        .text_color(p.blue.hsla())
        .cursor_pointer()
        .hover(|d| d.underline())
        .child(label.into())
}

impl PrWalkthroughPanel {
    /// A card: an icon, a title, a line of text, and buttons.
    fn card(
        &self,
        id: &'static str,
        glyph: (Icon, coqo_ui::Rgb),
        title: impl Into<SharedString>,
        text: Option<String>,
        actions: Vec<AnyElement>,
        cx: &App,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        div()
            .flex_1()
            .p(px(14.))
            .child(
                div()
                    .id(id)
                    .test_support()
                    .max_w(px(640.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(14.))
                    .rounded(px(14.))
                    .bg(p.surface.hsla())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(icon(glyph.0, px(14.), glyph.1.hsla()))
                            .child(
                                div()
                                    .id(SharedString::from(format!("{id}-title")))
                                    .test_support()
                                    .child(title.into()),
                            ),
                    )
                    .children(text.map(|text| {
                        div()
                            .id(SharedString::from(format!("{id}-text")))
                            .test_support()
                            .text_size(m.text_sm)
                            .text_color(p.text_muted.hsla())
                            .child(text)
                    }))
                    .children((!actions.is_empty()).then(|| {
                        div()
                            .mt(px(4.))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(10.))
                            .children(actions)
                    })),
            )
            .into_any_element()
    }

    fn render_offer(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let generate = |label: &'static str, primary: bool, cx: &mut Context<Self>| {
            button("pr-walkthrough-generate", label, primary, cx)
                .on_click(cx.listener(|this, _, _, cx| this.generate(cx)))
                .into_any_element()
        };
        match self.found.as_ref().map(|f| &f.walkthrough) {
            Some(PrWalkthrough::Committed { title, steps, .. }) => {
                let play = button("pr-walkthrough-play", "Play walkthrough", true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.play_committed(cx)))
                    .into_any_element();
                self.card(
                    "pr-walkthrough-committed",
                    (Icon::ListTree, p.sage),
                    format!("{title} · {}", steps_label(*steps)),
                    Some(format!(
                        "This pull request commits a walkthrough. Coqo checks #{} out locally to play it on the code.",
                        self.id.number
                    )),
                    vec![play, generate("Generate a new one", false, cx)],
                    cx,
                )
            }
            Some(PrWalkthrough::Attached { title, steps, .. }) => {
                let play = button("pr-walkthrough-play", "Play walkthrough", true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.play_committed(cx)))
                    .into_any_element();
                self.card(
                    "pr-walkthrough-attached",
                    (Icon::ListTree, p.sage),
                    format!("{title} · {}", steps_label(*steps)),
                    Some(format!(
                        "A walkthrough is attached to this pull request as a comment. Coqo checks #{} out locally to play it on the code.",
                        self.id.number
                    )),
                    vec![play, generate("Generate a new one", false, cx)],
                    cx,
                )
            }
            _ => self.card(
                "pr-walkthrough-none",
                (Icon::ListTree, p.lavender),
                "No walkthrough for this pull request yet",
                Some(format!(
                    "An agent walks you through the change step by step, anchored to its code, with what each part does, why, and what could go wrong. Coqo checks #{} out locally for it.",
                    self.id.number
                )),
                vec![generate("Generate a walkthrough", true, cx)],
                cx,
            ),
        }
    }

    fn render_writer(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let Some(writer) = &self.writer else {
            return div().into_any_element();
        };
        let state = writer
            .info
            .as_ref()
            .map_or(AgentState::Working, |i| i.state);
        let status = writer.info.as_ref().and_then(chat::status_line);
        let unpublished = self.stage == Stage::Unpublished;
        let (title, text) = if unpublished {
            (
                format!("{} finished without publishing a walkthrough", writer.agent),
                Some("Its chat says why. Ask it there, or try again.".to_owned()),
            )
        } else {
            (
                format!(
                    "{} is writing a walkthrough of #{}",
                    writer.agent, self.id.number
                ),
                Some(
                    "It plays here as soon as it is published. Questions and permission requests show in its chat."
                        .to_owned(),
                ),
            )
        };
        let chat = link("pr-walkthrough-chat", "Open chat", cx)
            .on_click(cx.listener(|this, _, window, cx| this.open_chat(window, cx)))
            .into_any_element();
        let progress = div()
            .id("pr-walkthrough-progress")
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla())
            .child(chat::agent_dot(state, "pr-walkthrough-agent-dot", cx))
            .child(chat::state_name(state))
            .children(status.map(|s| div().text_color(p.text.hsla()).child(s)))
            .into_any_element();
        let mut actions = vec![progress, chat];
        if unpublished {
            actions.push(
                button("pr-walkthrough-generate", "Try again", true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.generate(cx)))
                    .into_any_element(),
            );
        }
        let glyph = if unpublished {
            (Icon::CircleAlert, p.sand)
        } else {
            (Icon::Sparkles, p.lavender)
        };
        self.card("pr-walkthrough-writing", glyph, title, text, actions, cx)
    }

    /// Above the player: the coverage of the change request's diff, and
    /// the notice when the change request moved on.
    fn render_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let outdated = self.playing.as_ref().is_some_and(|(_, _, o)| *o);
        let coverage = self
            .player
            .as_ref()
            .and_then(|pl| pl.read(cx).walkthrough())
            .and_then(|w| w.coverage.clone());
        let coverage = coverage.map(|c| {
            let color = if c.is_complete() { p.sage } else { p.rose };
            div()
                .id("pr-walkthrough-coverage")
                .test_support()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(color.hsla())
                .child(icon(
                    if c.is_complete() {
                        Icon::Check
                    } else {
                        Icon::CircleAlert
                    },
                    px(12.),
                    color.hsla(),
                ))
                .child(coverage_label(&c))
        });
        let notice = outdated.then(|| {
            div()
                .id("pr-walkthrough-outdated")
                .test_support()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(p.sand.hsla())
                .child(icon(Icon::History, px(12.), p.sand.hsla()))
                .child("Made for an older version of this PR")
                .child(div().text_color(p.text_subtle.hsla()).child("·"))
                .child(
                    link("pr-walkthrough-regenerate", "Regenerate", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.generate(cx))),
                )
        });
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(16.))
            .px(px(14.))
            .py(px(8.))
            .border_b_1()
            .border_color(p.border.hsla())
            .text_size(m.text_sm)
            .children(coverage)
            .children(notice)
            .into_any_element()
    }
}

fn steps_label(n: u32) -> String {
    if n == 1 {
        "1 step".to_owned()
    } else {
        format!("{n} steps")
    }
}

impl Render for PrWalkthroughPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_player(window, cx);
        let p = cx.tokens().palette.clone();
        let body = match self.stage.clone() {
            Stage::Unlooked | Stage::Looking => self.card(
                "pr-walkthrough-looking",
                (Icon::LoaderCircle, p.blue),
                "Looking for a walkthrough…",
                None,
                Vec::new(),
                cx,
            ),
            Stage::Offer => self.render_offer(cx),
            Stage::Busy(message) => self.card(
                "pr-walkthrough-busy",
                (Icon::LoaderCircle, p.blue),
                message,
                None,
                Vec::new(),
                cx,
            ),
            Stage::NotCloned => {
                let repo = self.id.repo.to_string();
                let clone = button("pr-walkthrough-clone", format!("Clone {repo}…"), true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_clone_folder(cx)))
                    .into_any_element();
                self.card(
                    "pr-walkthrough-not-cloned",
                    (Icon::GitBranch, p.sand),
                    format!("{repo} isn't cloned here"),
                    Some(format!(
                        "A walkthrough needs the code. Clone {repo} once, and Coqo checks #{} out beside it.",
                        self.id.number
                    )),
                    vec![clone],
                    cx,
                )
            }
            Stage::Generating | Stage::Unpublished => self.render_writer(cx),
            Stage::Playing => match self.player.clone() {
                Some(player) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(self.render_bar(cx))
                    .child(div().flex_1().min_h_0().child(player))
                    .into_any_element(),
                None => div().into_any_element(),
            },
            Stage::Failed(message) => {
                let retry = link("pr-walkthrough-retry", "Try again", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.look(cx)))
                    .into_any_element();
                self.card(
                    "pr-walkthrough-failed",
                    (Icon::CircleAlert, p.rose),
                    "Couldn't load the walkthrough",
                    Some(message),
                    vec![retry],
                    cx,
                )
            }
        };
        div()
            .id(ROOT)
            .test_support()
            .flex_1()
            .min_h_0()
            .size_full()
            .flex()
            .flex_col()
            .child(body)
    }
}
