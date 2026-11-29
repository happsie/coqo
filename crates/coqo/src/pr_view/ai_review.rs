// SPDX-License-Identifier: Apache-2.0

//! The PR view's **AI review** tab (PLAN §7.8, issue #110, board 5).
//!
//! - **The skill** is the `review.skill` setting (ADR 0032): the name of a
//!   Claude Code skill the user has, or the path of a `SKILL.md`. It is
//!   read for the repository's clone (its `.coqo/settings.toml` can name
//!   the team's skill), never for the pull request's worktree, so a pull
//!   request cannot choose what reviews it. With none chosen, the tab says
//!   how to choose one: type its name, or pick one of the review skills
//!   the user's agent reported in its own sessions (ACP
//!   `available_commands`; Coqo never reads `~/.claude`), or run Coqo's
//!   default review prompt.
//! - **"Run <skill> on this PR"** checks the change request out (reason
//!   `review`, #108), starts an agent session there with the user's own
//!   agent, tells coqod the session reviews it (`prs/reviewSession`), and
//!   asks it ([`prompt`]) to run the skill and report every finding
//!   through the `propose_review_comments` tool only. The tab shows the
//!   session's progress, with a link to its chat.
//! - **The drafts** (coqod's, `prs/drafts`, followed by the PR view) list
//!   here as board 5's cards ([`super::drafts`]) and show in the diff:
//!   "Add to my review", "Edit", "Discard". Nothing is accepted or posted
//!   by itself; accepted drafts join the pending review, which only the
//!   user submits.

use coqo_protocol::methods::{
    agents::{
        self as agm, AgentState, AvailableCommand, ContentBlock, CreateSessionParams,
        ListSessionsParams, PromptParams, SessionId, SessionInfo, SessionParams,
    },
    ai_review::{self as arm, DraftState, ReviewSessionParams},
    codes,
    git::{CloneParams, CloneRepo},
    inbox::CloneUrls,
    pr_worktree::{self as pw, CheckoutParams, CheckoutReason, LocalState},
    prs::{self as pm, ChangeRef, PrParams},
    workspace::{self as wsm, OpenParams, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, AsyncApp, Context, Entity, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
        SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity,
        Window, div, px,
    },
    input::{PromptInput, PromptInputEvent},
    serde_json::Value,
    widgets::{Icon, TestSupportExt as _, icon},
};

use super::drafts::render_draft;
use super::threads::{PrThreadsState, composer_card, named};
use super::walkthrough::{button, call, failure, link};
use crate::{
    chat,
    daemon::{Daemon, EventStream},
    inbox::Inbox,
    settings::{self, REVIEW_SKILL, page::OpenSettingsAt},
    shell::Shell,
};

/// The root element of the tab.
pub const ROOT: &str = "pr-ai-review";

/// The settings section of `review.skill`.
pub const SETTINGS_SECTION: &str = "review";

/// What the tab shows above the drafts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The skill, and "Run <skill> on this PR" (or how to choose one).
    Idle,
    /// Something is under way: "Checking out #123 locally…".
    Busy(String),
    /// The repository is not cloned: offer to clone it.
    NotCloned,
    /// The agent is reviewing.
    Reviewing,
    /// The agent's turn ended.
    Finished,
    /// What went wrong.
    Failed(String),
}

/// The session running the review.
#[derive(Clone, Debug)]
pub struct Reviewer {
    pub session: SessionId,
    /// The agent's name: "Claude".
    pub agent: String,
    /// The skill it runs; `None`: Coqo's default review.
    pub skill: Option<String>,
    /// Its latest info, from `sessions/changes`.
    pub info: Option<SessionInfo>,
    /// The agent has been working (so idle again means its turn ended).
    worked: bool,
}

/// A `review.skill` value that names a `SKILL.md` rather than a skill.
fn is_path(skill: &str) -> bool {
    skill.contains('/') || skill.contains('\\') || skill.to_ascii_lowercase().ends_with(".md")
}

/// What the run button and the progress call skill `skill`.
pub fn skill_label(skill: Option<&str>) -> String {
    match skill {
        Some(s) => s.to_owned(),
        None => "Coqo's default review".to_owned(),
    }
}

/// The prompt that asks the agent to review change request `id` (titled
/// `title`) in its worktree with `skill` (`None`: Coqo's default review),
/// reporting only through `propose_review_comments`.
pub fn prompt(
    id: &ChangeRef,
    title: &str,
    merge_base: &str,
    head: &str,
    skill: Option<&str>,
) -> String {
    let pr = format!(
        "pull request {}/{}#{} \"{title}\"",
        id.repo.owner, id.repo.name, id.number
    );
    let how = match skill {
        Some(path) if is_path(path) => format!(
            "Review {pr} by following the review skill in {path}: read that file first and do what it says."
        ),
        Some(name) => format!("Use your `{name}` skill to review {pr}."),
        None => format!(
            "Review {pr}. Look for correctness bugs first, then security problems, missing or wrong tests, and code that is hard to follow; skip style a linter would catch, and report only what you are confident about."
        ),
    };
    format!(
        "{how} This folder is checked out at its head {head}; the change is `git diff {merge_base} {head}`. \
         Report every finding through the coqo-editor tool {tool}, anchored to lines of that diff \
         (side new for the head's lines), each with a short title, what is wrong and why, and a \
         suggested change when the fix is clear. Report findings only that way, not in the chat. \
         They are drafts the user reviews in Coqo: do not post anything to the pull request, do \
         not run gh or call the code host, and do not edit, commit or push files. When you are \
         done, say in one line how many comments you proposed.",
        tool = arm::PROPOSE_TOOL,
    )
}

/// The review skills among an agent's commands: those whose name or
/// description says review.
pub fn review_skills(commands: &[AvailableCommand]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for c in commands {
        let says = |s: &str| s.to_ascii_lowercase().contains("review");
        if (says(&c.name) || says(&c.description)) && !names.contains(&c.name) {
            names.push(c.name.clone());
        }
    }
    names
}

/// The tab. See the module docs.
pub struct PrAiReviewPanel {
    id: ChangeRef,
    threads: Entity<PrThreadsState>,
    title: String,
    revisions: Option<(String, String)>,
    clone_urls: CloneUrls,
    stage: Stage,
    reviewer: Option<Reviewer>,
    /// "Use this skill": the name typed.
    skill_input: Entity<PromptInput>,
    /// Review skills the user's agent reported in its sessions.
    known: Vec<String>,
    looked_for_skills: bool,
    _task: Option<Task<()>>,
    _session: Option<Task<()>>,
    _skills: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for PrAiReviewPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrAiReviewPanel")
            .field("id", &self.id)
            .field("stage", &self.stage)
            .finish_non_exhaustive()
    }
}

impl PrAiReviewPanel {
    /// The tab of change request `id`, over the view's review state.
    pub fn new(
        id: ChangeRef,
        threads: Entity<PrThreadsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let skill_input =
            cx.new(|cx| PromptInput::new("A skill's name, or a SKILL.md path", 1, 1, window, cx));
        let subscriptions = vec![
            cx.observe(&threads, |_, _, cx| cx.notify()),
            cx.subscribe(&skill_input, |this, _, event: &PromptInputEvent, cx| {
                if *event == PromptInputEvent::Submit {
                    this.use_typed_skill(cx);
                }
            }),
        ];
        Self {
            id,
            threads,
            title: String::new(),
            revisions: None,
            clone_urls: CloneUrls::default(),
            stage: Stage::Idle,
            reviewer: None,
            skill_input,
            known: Vec::new(),
            looked_for_skills: false,
            _task: None,
            _session: None,
            _skills: None,
            _subscriptions: subscriptions,
        }
    }

    /// The change request's title, revisions and clone URLs, once its
    /// header is in.
    pub fn set_change(&mut self, o: &pm::PrOverview) {
        o.details.title.clone_into(&mut self.title);
        self.revisions = Some((o.details.merge_base.clone(), o.details.head_sha.clone()));
        self.clone_urls = o.details.clone_urls.clone();
    }

    #[cfg(test)]
    pub fn stage(&self) -> &Stage {
        &self.stage
    }

    #[cfg(test)]
    pub fn reviewer(&self) -> Option<&Reviewer> {
        self.reviewer.as_ref()
    }

    #[cfg(test)]
    pub fn skill_input(&self) -> &Entity<PromptInput> {
        &self.skill_input
    }

    #[cfg(test)]
    pub fn set_known(&mut self, known: Vec<String>) {
        self.known = known;
        self.looked_for_skills = true;
    }

    /// The tab is shown: look for review skills the first time, when none
    /// is chosen.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        if !self.looked_for_skills && self.skill(cx).is_none() {
            self.find_known_skills(cx);
        }
    }

    fn set_stage(&mut self, stage: Stage, cx: &mut Context<Self>) {
        self.stage = stage;
        cx.notify();
    }

    /// The clone's workspace, whose settings name the repository's skill.
    fn repo_workspace(&self, cx: &App) -> Option<WorkspaceId> {
        let inbox = Inbox::global(cx)?;
        let row = inbox.read(cx).row(&self.id)?;
        row.local
            .as_ref()
            .and_then(|l| l.projects.first())
            .map(|p| p.workspace.clone())
    }

    /// The review skill in effect for the repository; `None`: none chosen.
    pub fn skill(&self, cx: &App) -> Option<String> {
        let ws = self.repo_workspace(cx);
        settings::get(cx)
            .value(REVIEW_SKILL, ws.as_ref())
            .and_then(|v| v.as_str().map(str::trim).map(str::to_owned))
            .filter(|s| !s.is_empty())
    }

    /// Choose `skill` in the user's settings.
    pub fn choose_skill(&mut self, skill: &str, cx: &mut Context<Self>) {
        let skill = skill.trim();
        if skill.is_empty() {
            return;
        }
        settings::set(
            cx,
            REVIEW_SKILL,
            Some(Value::String(skill.to_owned())),
            None,
        );
        cx.notify();
    }

    fn use_typed_skill(&mut self, cx: &mut Context<Self>) {
        let typed = self.skill_input.read(cx).text(cx);
        self.choose_skill(&typed, cx);
    }

    /// The review skills the user's agent reported in its open sessions
    /// (`sessions/get`'s `available_commands`).
    fn find_known_skills(&mut self, cx: &mut Context<Self>) {
        self.looked_for_skills = true;
        self._skills = Some(cx.spawn(async move |this, cx| {
            let Ok(list) = call::<agm::List>(ListSessionsParams::default(), cx).await else {
                return;
            };
            let mut known = Vec::new();
            for s in list.sessions.iter().filter(|s| !s.closed).take(5) {
                let params = SessionParams {
                    session: s.id.clone(),
                };
                if let Ok(snapshot) = call::<agm::Get>(params, cx).await {
                    for name in review_skills(&snapshot.available_commands) {
                        if !known.contains(&name) {
                            known.push(name);
                        }
                    }
                }
            }
            known.truncate(6);
            this.update(cx, |this, cx| {
                this.known = known;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Check the change request out for the review (#108) and bring it up
    /// to the head when it is behind. `Ok(None)`: not cloned.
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
                reason: Some(CheckoutReason::Review),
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

    /// "Run <skill> on this PR": with the chosen skill.
    pub fn run_skill(&mut self, cx: &mut Context<Self>) {
        let skill = self.skill(cx);
        if skill.is_some() {
            self.run(skill, cx);
        }
    }

    /// "Run Coqo's default review".
    pub fn run_default(&mut self, cx: &mut Context<Self>) {
        self.run(None, cx);
    }

    /// Run the review with `skill` (`None`: Coqo's default).
    fn run(&mut self, skill: Option<String>, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::Busy(_) | Stage::Reviewing) {
            return;
        }
        let id = self.id.clone();
        let title = self.title.clone();
        let revisions = self.revisions.clone();
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = async {
                let (merge_base, head) = match revisions {
                    Some(r) => r,
                    None => {
                        let o = call::<pm::Get>(PrParams { id: id.clone() }, cx)
                            .await
                            .map_err(|e| failure(&e))?;
                        (o.details.merge_base, o.details.head_sha)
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
                let provider = chat::preferred_provider(&providers)
                    .cloned()
                    .ok_or_else(|| "No agent is available to run the review".to_owned())?;
                let info = call::<agm::Create>(
                    CreateSessionParams {
                        provider: provider.id.clone(),
                        cwd: worktree.path.clone(),
                        workspace: Some(worktree.workspace.0.clone()),
                        title: Some(format!("Review of #{}", id.number)),
                        mode: None,
                        from: None,
                    },
                    cx,
                )
                .await
                .map_err(|e| format!("Couldn't start {}: {}", provider.name, failure(&e)))?;
                // Before it can draft: coqod knows what it reviews, and with
                // which skill (the cards say so).
                call::<arm::ReviewSession>(
                    ReviewSessionParams {
                        id: id.clone(),
                        session: info.id.clone(),
                        skill: skill.clone(),
                    },
                    cx,
                )
                .await
                .map_err(|e| failure(&e))?;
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
            // Follow before asking, so no change is missed.
            let feed = cx.update(|cx| {
                Daemon::global(cx).map(|d| {
                    d.read(cx).subscribe::<agm::Changes>(agm::ChangesParams {
                        workspace: Some(worktree.workspace.0.clone()),
                    })
                })
            });
            let Some(feed) = feed else { return };
            let Ok(sessions) = feed.await else {
                this.update(cx, |this, cx| {
                    this.set_stage(Stage::Failed("Lost the connection to coqod".into()), cx)
                })
                .ok();
                return;
            };
            let followed = this.update(cx, |this, cx| {
                this.reviewer = Some(Reviewer {
                    session: session.clone(),
                    agent: provider.name.clone(),
                    skill: skill.clone(),
                    info: Some(info),
                    worked: false,
                });
                this.follow(sessions, cx);
                this.set_stage(Stage::Reviewing, cx);
            });
            if followed.is_err() {
                return;
            }
            let text = prompt(&id, &title, &merge_base, &head, skill.as_deref());
            let asked = call::<agm::Prompt>(
                PromptParams {
                    session,
                    content: vec![ContentBlock::text(text)],
                },
                cx,
            )
            .await;
            if let Err(e) = asked {
                this.update(cx, |this, cx| {
                    this.set_stage(
                        Stage::Failed(format!("Couldn't ask {}: {}", provider.name, failure(&e))),
                        cx,
                    )
                })
                .ok();
            }
        }));
    }

    fn follow(&mut self, mut sessions: EventStream<SessionInfo>, cx: &mut Context<Self>) {
        let Some(session) = self.reviewer.as_ref().map(|r| r.session.clone()) else {
            return;
        };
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
        let Some(r) = &mut self.reviewer else { return };
        let working = info.state == AgentState::Working;
        let ended = (r.worked && !working && !info.state.needs_attention())
            || info.closed
            || info.state == AgentState::Error;
        r.worked |= working;
        r.info = Some(info);
        if ended && self.stage == Stage::Reviewing {
            self.stage = Stage::Finished;
        }
        cx.notify();
    }

    /// The session's chat.
    fn open_chat(&self, window: &mut Window, cx: &mut App) {
        let Some(r) = &self.reviewer else { return };
        let Some(shell) = Shell::of_window(window.window_handle(), cx) else {
            return;
        };
        let dock = shell.read(cx).dock().downgrade();
        chat::open_session(dock, r.session.clone(), window, cx);
    }

    fn open_settings(window: &mut Window, cx: &mut App) {
        window.dispatch_action(
            Box::new(OpenSettingsAt {
                section: SETTINGS_SECTION.into(),
            }),
            cx,
        );
    }

    /// "Clone owner/repo…": a folder, then `git/clone` into it, then run.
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

    fn clone_into(&mut self, parent: std::path::PathBuf, cx: &mut Context<Self>) {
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
        let params = CloneParams {
            url,
            ssh_url,
            dest: parent
                .join(&self.id.repo.name)
                .to_string_lossy()
                .into_owned(),
            name: Some(repo.clone()),
        };
        self.set_stage(Stage::Busy(format!("Cloning {repo}…")), cx);
        let skill = self.skill(cx);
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
                Ok(_) => {
                    this.stage = Stage::Idle;
                    this.run(skill, cx);
                }
                Err(e) => this.set_stage(Stage::Failed(e), cx),
            })
            .ok();
        }));
    }
}

// ---- rendering ------------------------------------------------------------------

impl PrAiReviewPanel {
    /// A card: an icon, a title, a line of text, and what goes under it.
    fn card(
        &self,
        id: &'static str,
        glyph: (Icon, coqo_ui::Rgb),
        title: impl Into<SharedString>,
        text: Option<String>,
        below: Vec<AnyElement>,
        cx: &App,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        div()
            .id(id)
            .test_support()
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
            .children(below)
            .into_any_element()
    }

    fn actions(children: Vec<AnyElement>) -> AnyElement {
        div()
            .mt(px(4.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .children(children)
            .into_any_element()
    }

    fn render_skill(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let number = self.id.number;
        let settings = link("pr-ai-review-settings", "Change in Settings", cx)
            .on_click(|_, window, cx| Self::open_settings(window, cx))
            .into_any_element();
        if let Some(skill) = self.skill(cx) {
            let run = button(
                "pr-ai-review-run",
                format!("Run {skill} on this PR"),
                true,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| this.run_skill(cx)))
            .into_any_element();
            return self.card(
                "pr-ai-review-skill",
                (Icon::Sparkles, p.lavender),
                format!("Review skill: {skill}"),
                Some(format!(
                    "An agent runs it in #{number}'s local worktree. Its findings come back here and in the diff as drafts you add to your review, edit or discard; nothing is posted until you submit your review."
                )),
                vec![Self::actions(vec![run, settings])],
                cx,
            );
        }
        let t = cx.tokens();
        let m = t.metrics.clone();
        let field = div()
            .id("pr-ai-review-skill-field")
            .test_support()
            .flex_1()
            .min_w(px(220.))
            .max_w(px(360.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(10.))
            .border_1()
            .border_color(p.border_strong.hsla())
            .bg(p.panel.hsla())
            .text_size(px(12.5))
            .font_family(m.font_mono.clone())
            .child(self.skill_input.clone())
            .into_any_element();
        let use_it = button("pr-ai-review-use", "Use this skill", true, cx)
            .on_click(cx.listener(|this, _, _, cx| this.use_typed_skill(cx)))
            .into_any_element();
        let known = (!self.known.is_empty()).then(|| {
            let chips: Vec<AnyElement> = self
                .known
                .iter()
                .map(|name| {
                    let pick = name.clone();
                    div()
                        .id(named(format!("pr-ai-review-known-{name}")))
                        .test_support()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(9.))
                        .bg(p.lavender.alpha(0.16))
                        .text_color(p.lavender.hsla())
                        .text_size(px(12.))
                        .font_family(m.font_mono.clone())
                        .cursor_pointer()
                        .child(name.clone())
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_skill(&pick, cx)))
                        .into_any_element()
                })
                .collect();
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .text_size(m.text_sm)
                .text_color(p.text_subtle.hsla())
                .child("Your agent has:")
                .children(chips)
                .into_any_element()
        });
        let default = button(
            "pr-ai-review-default",
            "Run Coqo's default review",
            false,
            cx,
        )
        .on_click(cx.listener(|this, _, _, cx| this.run_default(cx)))
        .into_any_element();
        let mut below = vec![Self::actions(vec![field, use_it])];
        below.extend(known);
        below.push(Self::actions(vec![default, settings]));
        self.card(
            "pr-ai-review-choose",
            (Icon::Sparkles, p.lavender),
            "Choose a review skill",
            Some(format!(
                "Name a Claude Code skill you have (from a plugin or your skills folder), or the path of a SKILL.md. An agent runs it in #{number}'s local worktree, and its findings come back as drafts you add to your review, edit or discard. A repository can name its own in .coqo/settings.toml."
            )),
            below,
            cx,
        )
    }

    fn render_reviewer(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let Some(r) = &self.reviewer else {
            return div().into_any_element();
        };
        let state = r.info.as_ref().map_or(AgentState::Working, |i| i.state);
        let status = r.info.as_ref().and_then(chat::status_line);
        let finished = self.stage == Stage::Finished;
        let drafted = self
            .threads
            .read(cx)
            .drafts()
            .iter()
            .filter(|d| d.session == r.session)
            .count();
        let skill = skill_label(r.skill.as_deref());
        let (title, text) = if finished {
            (
                match drafted {
                    0 => format!("{} finished without drafting comments", r.agent),
                    1 => format!("{} finished the review · 1 draft", r.agent),
                    n => format!("{} finished the review · {n} drafts", r.agent),
                },
                Some(if drafted == 0 {
                    "Its chat says why. Ask it there, or run the review again.".to_owned()
                } else {
                    "Add each draft to your review, edit it or discard it. Nothing is posted until you submit your review.".to_owned()
                }),
            )
        } else {
            (
                format!("{} is reviewing #{} with {skill}", r.agent, self.id.number),
                Some(
                    "Its findings show here and in the diff as it drafts them. Questions and permission requests show in its chat."
                        .to_owned(),
                ),
            )
        };
        let chat = link("pr-ai-review-chat", "Open chat", cx)
            .on_click(cx.listener(|this, _, window, cx| this.open_chat(window, cx)))
            .into_any_element();
        let progress = div()
            .id("pr-ai-review-progress")
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla())
            .child(chat::agent_dot(state, "pr-ai-review-agent-dot", cx))
            .child(chat::state_name(state))
            .children(status.map(|s| div().text_color(p.text.hsla()).child(s)))
            .into_any_element();
        let mut actions = vec![progress, chat];
        if finished {
            actions.push(
                button("pr-ai-review-again", "Run again", false, cx)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let skill = this.reviewer.as_ref().and_then(|r| r.skill.clone());
                        this.run(skill, cx);
                    }))
                    .into_any_element(),
            );
        }
        let glyph = if finished {
            (Icon::Check, p.sage)
        } else {
            (Icon::Sparkles, p.lavender)
        };
        self.card(
            "pr-ai-review-running",
            glyph,
            title,
            text,
            vec![Self::actions(actions)],
            cx,
        )
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        match self.stage.clone() {
            Stage::Idle => self.render_skill(cx),
            Stage::Busy(message) => self.card(
                "pr-ai-review-busy",
                (Icon::LoaderCircle, p.blue),
                message,
                None,
                Vec::new(),
                cx,
            ),
            Stage::NotCloned => {
                let repo = self.id.repo.to_string();
                let clone = button("pr-ai-review-clone", format!("Clone {repo}…"), true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.pick_clone_folder(cx)))
                    .into_any_element();
                self.card(
                    "pr-ai-review-not-cloned",
                    (Icon::GitBranch, p.sand),
                    format!("{repo} isn't cloned here"),
                    Some(format!(
                        "The review runs on the code. Clone {repo} once, and Coqo checks #{} out beside it.",
                        self.id.number
                    )),
                    vec![Self::actions(vec![clone])],
                    cx,
                )
            }
            Stage::Reviewing | Stage::Finished => self.render_reviewer(cx),
            Stage::Failed(message) => {
                let retry = link("pr-ai-review-retry", "Back", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.set_stage(Stage::Idle, cx)))
                    .into_any_element();
                self.card(
                    "pr-ai-review-failed",
                    (Icon::CircleAlert, p.rose),
                    "Couldn't run the review",
                    Some(message),
                    vec![Self::actions(vec![retry])],
                    cx,
                )
            }
        }
    }

    fn render_drafts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let state = self.threads.read(cx);
        if state.drafts().is_empty() {
            return None;
        }
        let open = state.open_draft_count();
        let accepted = state
            .drafts()
            .iter()
            .filter(|d| d.state == DraftState::Accepted)
            .count();
        let editing = state.editing_draft();
        let weak = self.threads.downgrade();
        let mut cards: Vec<AnyElement> = Vec::new();
        // Open drafts first, then those already in the review.
        let ordered = state.open_drafts().chain(
            state
                .drafts()
                .iter()
                .filter(|d| d.state == DraftState::Accepted),
        );
        for d in ordered {
            if editing == Some(d.id)
                && let Some(c) = composer_card(&self.threads, cx)
            {
                cards.push(c);
                continue;
            }
            cards.push(render_draft(d, state, weak.clone(), true, cx));
        }
        let summary = match (open, accepted) {
            (0, a) => format!("All drafts handled · {a} in your review"),
            (o, 0) => format!("{o} to review"),
            (o, a) => format!("{o} to review · {a} in your review"),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text.hsla())
                                .child("Drafts"),
                        )
                        .child(
                            div()
                                .id("pr-ai-review-count")
                                .test_support()
                                .text_size(m.text_sm)
                                .text_color(p.text_muted.hsla())
                                .child(summary),
                        ),
                )
                .children(cards)
                .into_any_element(),
        )
    }
}

impl Render for PrAiReviewPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.render_status(cx);
        let drafts = self.render_drafts(cx);
        div()
            .id(ROOT)
            .test_support()
            .flex_1()
            .min_h_0()
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .max_w(px(800.))
                    .p(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(status)
                    .children(drafts),
            )
    }
}
