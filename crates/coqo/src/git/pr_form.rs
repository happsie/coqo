// SPDX-License-Identifier: Apache-2.0

//! The Git pane's "Create pull request" form (#756, ADR 0039 "Opening a
//! change request").
//!
//! The pull-request button beside Push opens it for the branch the shown
//! root is on. It reads where the pull request would go (`prs/target`: the
//! host repository, the base, the merge base, whether the remote has
//! `HEAD`), and if one is open already for the branch it opens that one in
//! the PR view instead. Otherwise it asks the agent for a title and a
//! description ([`super::pr_draft`], started by itself while both are
//! empty), and **Create pull request** pushes the branch first when the
//! remote doesn't have `HEAD` (the pane's own push, with its notice), then
//! opens it (`prs/create`) and shows it in the PR view.
//!
//! Nothing is posted until the user presses Create.

use coqo_protocol::methods::{
    git::GitChangeKind,
    inbox::ChangeRef,
    prs::{self as pm, PrCreateParams, PrTarget, PrTargetParams},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, Context, ElementId, Entity, EventEmitter, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
    },
    input::{PromptInput, PromptInputEvent},
    popup::{below, dropdown},
    widgets::{
        FluentBuilder as _, Glyph, Icon, TestSupportExt as _, field_frame, glyph, icon, primary,
        raised, section_label, spinner,
    },
};

use super::{
    draft::{CommitDrafter, DraftEvent, DraftRequest, DraftState, LOOKING},
    model::{GitModel, GitModelEvent, RemoteOp},
    pr_draft::{PROMPT_SETTING, PrSpec},
};
use crate::daemon::{Daemon, DaemonError};

/// What `prs/target` said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Loading,
    Ready(Box<PrTarget>),
    Failed(String),
}

/// Where Create is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Editing,
    /// Pushing the branch first.
    Pushing,
    /// `prs/create` is on its way.
    Creating,
}

/// The open form.
#[derive(Clone, Debug)]
struct Open {
    root: RootId,
    workspace: WorkspaceId,
    cwd: String,
    target: Target,
    /// Bumped by every `prs/target`: an older answer is dropped.
    loads: u64,
    as_draft: bool,
    step: Step,
    error: Option<String>,
}

/// Emitted by a [`PrForm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrFormEvent {
    /// Show this change request in the PR view: the one just opened, or
    /// the one already open for the branch.
    Show(ChangeRef),
}

/// The form, for one Git pane.
pub struct PrForm {
    model: Entity<GitModel>,
    drafter: Entity<CommitDrafter>,
    title: Entity<PromptInput>,
    body: Entity<PromptInput>,
    open: Option<Open>,
    /// What the last create (or an open one found instead) did, until
    /// dismissed.
    note: Option<String>,
    /// The base's dropdown, while it is open.
    picker: Option<BasePicker>,
    _subscriptions: Vec<Subscription>,
}

/// The base dropdown: a filter over the remote's branches (#795), like the
/// "New worktree" form's.
struct BasePicker {
    filter: Entity<PromptInput>,
    _events: Subscription,
}

/// The `bases` whose name holds `filter` (case ignored), in their order.
fn matching_bases(bases: Vec<String>, filter: &str) -> Vec<String> {
    let filter = filter.trim().to_lowercase();
    bases
        .into_iter()
        .filter(|b| filter.is_empty() || b.to_lowercase().contains(&filter))
        .collect()
}

impl std::fmt::Debug for PrForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrForm")
            .field("open", &self.open)
            .field("note", &self.note)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<PrFormEvent> for PrForm {}

impl PrForm {
    pub fn new(model: Entity<GitModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let title = cx.new(|cx| PromptInput::new("Title", 1, 2, window, cx));
        let body = cx.new(|cx| {
            let mut body = PromptInput::new("Description", 4, 14, window, cx);
            // A description has paragraphs.
            body.set_submit_on_enter(false, cx);
            body
        });
        let drafter = cx.new(CommitDrafter::new);
        let subscriptions = vec![
            cx.observe(&drafter, |_, _, cx| cx.notify()),
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.subscribe_in(&drafter, window, |this, _, event, window, cx| {
                if let DraftEvent::PrDrafted { root, title, body } = event
                    && this.open.as_ref().is_some_and(|o| o.root == *root)
                {
                    this.title.update(cx, |t, cx| t.set_text(title, window, cx));
                    this.body.update(cx, |b, cx| b.set_text(body, window, cx));
                }
            }),
            cx.subscribe(&model, |this, model, event, cx| match event {
                GitModelEvent::Remote {
                    root,
                    op: RemoteOp::Push,
                    ok,
                    ..
                } => this.pushed(*root, *ok, &model, cx),
                GitModelEvent::Changed { root, kinds }
                    if kinds
                        .iter()
                        .any(|k| matches!(k, GitChangeKind::Head | GitChangeKind::Refs)) =>
                {
                    this.head_moved(*root, cx);
                }
                _ => {}
            }),
        ];
        Self {
            model,
            drafter,
            title,
            body,
            open: None,
            note: None,
            picker: None,
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Whether it draws anything: the open form, or the last create's note.
    pub fn shows_anything(&self) -> bool {
        self.open.is_some() || self.note.is_some()
    }

    /// The root it is open for.
    pub fn root(&self) -> Option<RootId> {
        self.open.as_ref().map(|o| o.root)
    }

    #[cfg(test)]
    pub fn target(&self) -> Option<&Target> {
        self.open.as_ref().map(|o| &o.target)
    }

    #[cfg(test)]
    pub fn step(&self) -> Option<Step> {
        self.open.as_ref().map(|o| o.step)
    }

    /// What the form says went wrong, under its fields.
    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.open.as_ref().and_then(|o| o.error.as_deref())
    }

    #[cfg(test)]
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    #[cfg(test)]
    pub fn title_input(&self) -> &Entity<PromptInput> {
        &self.title
    }

    #[cfg(test)]
    pub fn body_input(&self) -> &Entity<PromptInput> {
        &self.body
    }

    /// Open the form for the branch `root` is on (or close it, if it is
    /// open for it).
    pub fn toggle(&mut self, root: RootId, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|o| o.root == root) {
            self.close(window, cx);
        } else {
            self.open(root, window, cx);
        }
    }

    /// Open the form for the branch `root` is on.
    pub fn open(&mut self, root: RootId, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|o| o.root == root) {
            return;
        }
        let Some(workspace) = self.model.read(cx).workspace().cloned() else {
            return;
        };
        let Some(cwd) = workspace
            .roots
            .iter()
            .find(|r| r.id == root)
            .map(|r| r.path.clone())
        else {
            return;
        };
        self.drafter.update(cx, |d, cx| d.cancel(cx));
        self.title.update(cx, |t, cx| t.set_text("", window, cx));
        self.body.update(cx, |b, cx| b.set_text("", window, cx));
        self.note = None;
        self.picker = None;
        self.open = Some(Open {
            root,
            workspace: workspace.id,
            cwd,
            target: Target::Loading,
            loads: 0,
            as_draft: false,
            step: Step::Editing,
            error: None,
        });
        self.load(None, cx);
    }

    /// The form open for `root` on `target`, with this text, without a
    /// daemon: for the screenshots.
    #[cfg(test)]
    pub fn set_for_tests(
        &mut self,
        root: RootId,
        workspace: WorkspaceId,
        target: PrTarget,
        text: (&str, &str),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.title
            .update(cx, |t, cx| t.set_text(text.0, window, cx));
        self.body.update(cx, |b, cx| b.set_text(text.1, window, cx));
        self.open = Some(Open {
            root,
            workspace,
            cwd: String::new(),
            target: Target::Ready(Box::new(target)),
            loads: 1,
            as_draft: true,
            step: Step::Editing,
            error: None,
        });
        cx.notify();
    }

    /// Close the form; what was typed goes.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drafter.update(cx, |d, cx| d.cancel(cx));
        self.open = None;
        self.picker = None;
        self.title.update(cx, |t, cx| t.set_text("", window, cx));
        self.body.update(cx, |b, cx| b.set_text("", window, cx));
        cx.notify();
    }

    pub fn dismiss_note(&mut self, cx: &mut Context<Self>) {
        self.note = None;
        cx.notify();
    }

    /// Merge into `base` instead.
    pub fn set_base(&mut self, base: String, cx: &mut Context<Self>) {
        self.picker = None;
        // A draft in progress describes the commits since the old base.
        self.drafter.update(cx, |d, cx| d.cancel(cx));
        self.load(Some(base), cx);
    }

    /// `root`'s `HEAD` or refs moved while the form is open (a commit, a
    /// checkout): what it knows about the branch is stale, so look again
    /// (same base). Not while it pushes or creates: those run on what the
    /// form showed, and the daemon refuses a branch that moved.
    fn head_moved(&mut self, root: RootId, cx: &mut Context<Self>) {
        let Some(open) = self
            .open
            .as_ref()
            .filter(|o| o.root == root && o.step == Step::Editing)
        else {
            return;
        };
        let base = match &open.target {
            Target::Ready(t) => Some(t.base.clone()),
            _ => None,
        };
        self.drafter.update(cx, |d, cx| d.cancel(cx));
        self.load(base, cx);
    }

    /// Whether the agent is drafting the title and description.
    #[cfg(test)]
    pub fn is_drafting(&self, cx: &App) -> bool {
        self.drafter.read(cx).is_drafting()
    }

    /// The base dropdown's filter, while it is open.
    #[cfg(test)]
    pub fn base_filter(&self) -> Option<Entity<PromptInput>> {
        self.picker.as_ref().map(|p| p.filter.clone())
    }

    /// The bases the open dropdown lists for what its filter holds.
    fn shown_bases(&self, cx: &App) -> Vec<String> {
        let (Some(open), Some(picker)) = (&self.open, &self.picker) else {
            return Vec::new();
        };
        let Target::Ready(target) = &open.target else {
            return Vec::new();
        };
        let typed = picker.filter.read(cx).text(cx);
        matching_bases(self.bases(target, cx), &typed)
    }

    /// Ask `prs/target` where the branch goes, into `base` (default: the
    /// remote's default branch).
    fn load(&mut self, base: Option<String>, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(daemon) = Daemon::global(cx) else {
            open.target = Target::Failed("coqod isn't connected".into());
            cx.notify();
            return;
        };
        open.loads += 1;
        open.target = Target::Loading;
        let (loads, root) = (open.loads, open.root);
        let call = daemon.read(cx).request::<pm::Target>(PrTargetParams {
            workspace: open.workspace.clone(),
            root,
            base,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| this.loaded(root, loads, result, cx))
                .ok();
        })
        .detach();
    }

    fn loaded(
        &mut self,
        root: RootId,
        loads: u64,
        result: Result<PrTarget, DaemonError>,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self
            .open
            .as_mut()
            .filter(|o| o.root == root && o.loads == loads)
        else {
            return;
        };
        match result {
            Ok(target) => {
                if let Some(existing) = target.existing.clone() {
                    // One is open already: show it rather than a second.
                    self.drafter.update(cx, |d, cx| d.cancel(cx));
                    self.open = None;
                    self.note = Some(format!(
                        "#{} is already open for {}",
                        existing.id.number, target.branch
                    ));
                    cx.emit(PrFormEvent::Show(existing.id));
                    cx.notify();
                    return;
                }
                open.target = Target::Ready(Box::new(target));
                open.error = None;
                cx.notify();
                // Draft by itself while there is nothing to keep.
                let empty = self.title.read(cx).text(cx).trim().is_empty()
                    && self.body.read(cx).text(cx).trim().is_empty();
                if empty && !self.drafter.read(cx).is_drafting() {
                    self.draft(cx);
                }
            }
            Err(e) => {
                open.target = Target::Failed(e.to_string());
                cx.notify();
            }
        }
    }

    /// Why the agent can't draft now, for Draft's tooltip; `None` when it
    /// can.
    pub fn cannot_draft(&self, cx: &App) -> Option<String> {
        let open = self.open.as_ref()?;
        if let Some(why) = self.drafter.read(cx).no_agent(cx) {
            // The provider list is still on its way: a draft looks it up.
            if why != LOOKING {
                return Some(why);
            }
        }
        match &open.target {
            Target::Ready(t) if t.ahead == 0 => Some(nothing_ahead(t)),
            Target::Ready(t) if t.merge_base.is_none() => Some(format!(
                "Coqo doesn't have {}/{} here: fetch first",
                t.remote, t.base
            )),
            Target::Ready(_) => None,
            Target::Loading => Some("Looking up where the branch goes…".into()),
            Target::Failed(why) => Some(why.clone()),
        }
    }

    /// Ask the agent for a title and a description.
    pub fn draft(&mut self, cx: &mut Context<Self>) {
        if self.cannot_draft(cx).is_some() {
            return;
        }
        let Some(open) = &self.open else {
            return;
        };
        let Target::Ready(target) = &open.target else {
            return;
        };
        let Some(merge_base) = target.merge_base.clone() else {
            return;
        };
        let instructions = crate::settings::get(cx)
            .value(PROMPT_SETTING, Some(&open.workspace))
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let request = DraftRequest {
            workspace: open.workspace.clone(),
            root: open.root,
            cwd: open.cwd.clone(),
        };
        let spec = PrSpec {
            base: target.base.clone(),
            merge_base,
            instructions,
        };
        self.drafter
            .update(cx, |d, cx| d.start_pr(request, spec, cx));
    }

    pub fn toggle_as_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.as_draft = !open.as_draft;
            cx.notify();
        }
    }

    /// Open the base dropdown, its filter focused, or close it.
    pub fn toggle_base_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none() {
            return;
        }
        if self.picker.take().is_some() {
            cx.notify();
            return;
        }
        let filter = cx.new(|cx| PromptInput::new("Filter branches", 1, 1, window, cx));
        let events = cx.subscribe_in(&filter, window, |this, _, event, window, cx| match event {
            // Enter takes the first branch the filter leaves.
            PromptInputEvent::Submit => {
                if let Some(base) = this.shown_bases(cx).into_iter().next() {
                    this.set_base(base, cx);
                }
            }
            PromptInputEvent::Cancel => this.toggle_base_picker(window, cx),
            PromptInputEvent::Changed => cx.notify(),
            PromptInputEvent::Key(_) | PromptInputEvent::PasteImage => {}
        });
        let focus = coqo_ui::gpui::Focusable::focus_handle(filter.read(cx), cx);
        window.focus(&focus, cx);
        self.picker = Some(BasePicker {
            filter,
            _events: events,
        });
        cx.notify();
    }

    /// Why Create can't run now; `None` when it can.
    pub fn cannot_create(&self, cx: &App) -> Option<String> {
        let open = self.open.as_ref()?;
        if open.step != Step::Editing {
            return Some("Creating the pull request…".into());
        }
        match &open.target {
            Target::Loading => return Some("Looking up where the branch goes…".into()),
            Target::Failed(why) => return Some(why.clone()),
            Target::Ready(t) if t.ahead == 0 && t.base_rev.is_some() => {
                return Some(nothing_ahead(t));
            }
            Target::Ready(_) => {}
        }
        if self.title.read(cx).text(cx).trim().is_empty() {
            return Some("Give the pull request a title".into());
        }
        if self.model.read(cx).remote_run().is_some() {
            return Some("Wait for the fetch, pull or push to finish".into());
        }
        None
    }

    /// Push the branch if the remote doesn't have `HEAD`, then open the
    /// pull request.
    pub fn create(&mut self, cx: &mut Context<Self>) {
        if self.cannot_create(cx).is_some() {
            return;
        }
        let Some(open) = &mut self.open else {
            return;
        };
        let Target::Ready(target) = &open.target else {
            return;
        };
        open.error = None;
        if target.pushed {
            open.step = Step::Creating;
            self.send(cx);
        } else {
            open.step = Step::Pushing;
            let root = open.root;
            self.model
                .update(cx, |m, cx| m.start_remote(root, RemoteOp::Push, None, cx));
            // A push that couldn't start (another one runs) ends here.
            if self.model.read(cx).remote_run().is_none()
                && let Some(open) = &mut self.open
            {
                open.step = Step::Editing;
                open.error = Some("Couldn't start the push".into());
            }
        }
        cx.notify();
    }

    /// A push of `root` finished: on to `prs/create`, unless it failed.
    fn pushed(&mut self, root: RootId, ok: bool, model: &Entity<GitModel>, cx: &mut Context<Self>) {
        let Some(open) = self
            .open
            .as_mut()
            .filter(|o| o.root == root && o.step == Step::Pushing)
        else {
            return;
        };
        // A push that never reached coqod leaves no notice but is no
        // success either.
        let failed = (!ok).then(|| {
            model
                .read(cx)
                .remote_notice()
                .filter(|n| n.root == root && n.failed)
                .map(|n| n.text.clone())
                .unwrap_or_else(|| "coqod isn't connected".into())
        });
        match failed {
            Some(why) => {
                open.step = Step::Editing;
                open.error = Some(format!("Couldn't push: {why}"));
            }
            None => {
                open.step = Step::Creating;
                self.send(cx);
            }
        }
        cx.notify();
    }

    /// `prs/create`, with what the form holds.
    fn send(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Target::Ready(target) = &open.target else {
            return;
        };
        let Some(daemon) = Daemon::global(cx) else {
            open.step = Step::Editing;
            open.error = Some("coqod isn't connected".into());
            return;
        };
        let host = target.repo.host.clone();
        let root = open.root;
        let call = daemon.read(cx).request::<pm::Create>(PrCreateParams {
            workspace: open.workspace.clone(),
            root,
            base: target.base.clone(),
            title: self.title.read(cx).text(cx).trim().to_owned(),
            body: self.body.read(cx).text(cx).trim().to_owned(),
            draft: open.as_draft && target.drafts,
            branch: Some(target.branch.clone()),
            head_sha: target.head_sha.clone(),
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(open) = this
                    .open
                    .as_mut()
                    .filter(|o| o.root == root && o.step == Step::Creating)
                else {
                    return;
                };
                match result {
                    Ok(created) => {
                        this.open = None;
                        this.note = Some(format!("Opened #{} on {host}", created.id.number));
                        cx.emit(PrFormEvent::Show(created.id));
                    }
                    Err(e) => {
                        open.step = Step::Editing;
                        open.error = Some(format!("Couldn't create the pull request: {e}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The remote's branches the pull request can merge into: those of
    /// `remote`, without its `HEAD` and the branch itself.
    fn bases(&self, target: &PrTarget, cx: &App) -> Vec<String> {
        let model = self.model.read(cx);
        let Some(repo) = self.root().and_then(|r| model.root(r)) else {
            return Vec::new();
        };
        let prefix = format!("{}/", target.remote);
        repo.branches
            .iter()
            .filter(|b| b.remote)
            .filter_map(|b| b.name.strip_prefix(&prefix))
            .filter(|b| *b != "HEAD" && *b != target.head)
            .map(str::to_owned)
            .collect()
    }
}

/// "loyalty has no commits that main lacks".
fn nothing_ahead(t: &PrTarget) -> String {
    format!("{} has no commits that {} lacks", t.branch, t.base)
}

fn id(name: &str) -> ElementId {
    ElementId::Name(SharedString::from(format!("git-pr-{name}")))
}

impl Render for PrForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let Some(open) = self.open.clone() else {
            // What the last create did.
            return match self.note.clone() {
                Some(note) => div()
                    .id(id("note"))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(m.radius_field)
                    .bg(p.surface.hsla())
                    .text_size(m.text_xs)
                    .text_color(p.text.hsla())
                    .child(icon(Icon::Check, px(13.), p.green.hsla()))
                    .child(div().flex_1().min_w_0().child(note))
                    .child(
                        div()
                            .id(id("note-close"))
                            .test_support()
                            .cursor_pointer()
                            .child(icon(Icon::X, px(12.), p.text_subtle.hsla()))
                            .on_click(cx.listener(|this, _, _, cx| this.dismiss_note(cx))),
                    )
                    .into_any_element(),
                None => div().into_any_element(),
            };
        };
        let field = |child: AnyElement, name: &str| {
            div()
                .id(id(name))
                .test_support()
                .px(px(8.))
                .py(px(3.))
                .rounded(m.radius_field)
                .bg(p.ground.hsla())
                .border_1()
                .border_color(p.border.hsla())
                .text_size(m.text_sm)
                .child(child)
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(section_label("New pull request", cx).px_0())
            .child(
                div()
                    .id(id("close"))
                    .test_support()
                    .cursor_pointer()
                    .child(icon(Icon::X, px(12.), p.text_subtle.hsla()))
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            );
        let route: AnyElement = match &open.target {
            Target::Loading => div()
                .id(id("loading"))
                .test_support()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(m.text_xs)
                .text_color(p.text_muted.hsla())
                .child(spinner(id("loading-spinner"), px(12.), p.sand.hsla()))
                .child("Looking up where the branch goes…")
                .into_any_element(),
            Target::Failed(why) => div()
                .id(id("target-error"))
                .test_support()
                .text_size(m.text_xs)
                .text_color(p.rose.hsla())
                .child(why.clone())
                .into_any_element(),
            Target::Ready(target) => {
                let ahead = match target.ahead {
                    1 => "1 commit".to_owned(),
                    n => format!("{n} commits"),
                };
                let pushed = if target.pushed {
                    format!("on {}", target.remote)
                } else {
                    format!("pushed to {} first", target.remote)
                };
                let route = div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(target.branch.clone()),
                    )
                    .child("into")
                    .child(
                        raised(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .px(px(6.))
                                .py(px(2.)),
                            cx,
                        )
                        .id(id("base"))
                        .test_support()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text.hsla())
                        .child(target.base.clone())
                        .child(icon(Icon::ChevronDown, px(11.), p.text_subtle.hsla()))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_base_picker(window, cx)),
                        ),
                    );
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(route)
                    .child(
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_muted.hsla())
                            .child(format!("{ahead} · {pushed}")),
                    )
                    .into_any_element()
            }
        };
        let picker = match (&open.target, &self.picker) {
            (Target::Ready(target), Some(picker)) => {
                let any = !self.bases(target, cx).is_empty();
                let rows: Vec<_> = self
                    .shown_bases(cx)
                    .into_iter()
                    .enumerate()
                    .map(|(ix, name)| {
                        let current = name == target.base;
                        let pick = name.clone();
                        div()
                            .id(ElementId::NamedInteger(
                                "git-pr-base-option".into(),
                                ix as u64,
                            ))
                            .test_support()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(8.))
                            .h(m.menu_row_height)
                            .whitespace_nowrap()
                            .px(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(m.text_sm)
                            .when(current, |d| d.bg(p.surface_selected.hsla()))
                            .hover(|s| s.bg(p.surface_selected.hsla()))
                            .child(div().w(px(14.)).flex_none().children(
                                current.then(|| icon(Icon::Check, px(13.), p.sage.hsla())),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if current { p.text } else { p.text_muted }.hsla())
                                    .child(name),
                            )
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.set_base(pick.clone(), cx)),
                            )
                    })
                    .collect();
                let empty = match (any, rows.is_empty()) {
                    (false, _) => Some("No other branches on the remote: fetch first"),
                    (true, true) => Some("No branch matches"),
                    (true, false) => None,
                };
                Some(
                    dropdown(id("bases"), cx)
                        .test_support()
                        .child(
                            div()
                                .px(px(4.))
                                .py(px(4.))
                                .child(field_frame(cx).w_full().child(picker.filter.clone())),
                        )
                        .child(
                            div()
                                .id(id("base-items"))
                                .flex()
                                .flex_col()
                                .max_h(px(180.))
                                .overflow_y_scroll()
                                .children(empty.map(|why| {
                                    div()
                                        .px(px(8.))
                                        .py(px(4.))
                                        .text_size(m.text_xs)
                                        .text_color(p.text_subtle.hsla())
                                        .child(why)
                                }))
                                .children(rows),
                        ),
                )
            }
            _ => None,
        };
        let drafting = self.drafter.read(cx).is_drafting();
        let draft_failed = match self.drafter.read(cx).state() {
            DraftState::Failed(e) => Some(e.clone()),
            _ => None,
        };
        let cannot_draft = self.cannot_draft(cx);
        let draft_base = raised(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h(m.control_height)
                .px(px(10.))
                .rounded(m.radius_control)
                .text_size(m.text_sm),
            cx,
        )
        .id(id("draft"))
        .test_support();
        let (draft_tip, draft): (SharedString, _) = if drafting {
            (
                "Stop drafting".into(),
                draft_base
                    .cursor_pointer()
                    .text_color(p.sand.hsla())
                    .child(spinner(id("draft-spinner"), px(13.), p.sand.hsla()))
                    .child("Drafting…")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.drafter.update(cx, |d, cx| d.cancel(cx));
                    })),
            )
        } else if let Some(why) = cannot_draft {
            (
                why.into(),
                draft_base
                    .text_color(p.text_subtle.hsla())
                    .child(icon(Icon::Sparkles, px(13.), p.text_subtle.hsla()))
                    .child("Draft"),
            )
        } else {
            (
                "Ask the agent for a title and a description".into(),
                draft_base
                    .cursor_pointer()
                    .text_color(p.text.hsla())
                    .child(icon(Icon::Sparkles, px(13.), p.text_muted.hsla()))
                    .child("Draft")
                    .on_click(cx.listener(|this, _, _, cx| this.draft(cx))),
            )
        };
        let drafts_supported = matches!(&open.target, Target::Ready(t) if t.drafts);
        let as_draft = div()
            .id(id("as-draft"))
            .test_support()
            .flex()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla())
            .child(icon(
                if open.as_draft {
                    Icon::Check
                } else {
                    Icon::Square
                },
                px(13.),
                if open.as_draft {
                    p.sage.hsla()
                } else {
                    p.text_subtle.hsla()
                },
            ))
            .child("Open as a draft")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_as_draft(cx)));
        let cannot_create = self.cannot_create(cx);
        let create_label = match open.step {
            Step::Editing => "Create pull request",
            Step::Pushing => "Pushing…",
            Step::Creating => "Creating…",
        };
        let create_base = div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .h(m.control_height)
            .rounded(m.radius_control)
            .text_size(m.text_sm);
        let create = if cannot_create.is_none() {
            primary(create_base, cx)
                .id(id("create"))
                .test_support()
                .cursor_pointer()
                .child(icon(Icon::GitPullRequest, px(13.), p.ground.hsla()))
                .child(create_label)
                .on_click(cx.listener(|this, _, _, cx| this.create(cx)))
        } else {
            raised(create_base, cx)
                .id(id("create"))
                .test_support()
                .text_color(p.text_subtle.hsla())
                .child(glyph(
                    id("create-spinner"),
                    if open.step == Step::Editing {
                        Icon::GitPullRequest.into()
                    } else {
                        Glyph::Spinner
                    },
                    px(13.),
                    if open.step == Step::Editing {
                        p.text_subtle.hsla()
                    } else {
                        p.sand.hsla()
                    },
                ))
                .child(create_label)
        };
        let create_tip: SharedString = cannot_create
            .unwrap_or_else(|| "Open it on the code host and show it here".into())
            .into();
        let cancel = raised(
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(m.control_height)
                .px(px(10.))
                .rounded(m.radius_control)
                .text_size(m.text_sm),
            cx,
        )
        .id(id("cancel"))
        .test_support()
        .cursor_pointer()
        .text_color(p.text.hsla())
        .child("Cancel")
        .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)));
        let error = open
            .error
            .clone()
            .or_else(|| draft_failed.map(|e| format!("Couldn't draft: {e}")));
        div()
            .id(id("form"))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(m.radius_control)
            .bg(p.surface.hsla())
            .border_1()
            .border_color(p.border_strong.hsla())
            .child(header)
            .child(div().relative().child(route).children(picker.map(below)))
            .child(field(self.title.clone().into_any_element(), "title"))
            .child(field(self.body.clone().into_any_element(), "body"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(draft.tooltip(move |_, cx| super::pane::tooltip(draft_tip.clone(), cx)))
                    .when(drafts_supported, |d| d.child(as_draft)),
            )
            .child(
                div().flex().gap(px(6.)).child(cancel).child(
                    create.tooltip(move |_, cx| super::pane::tooltip(create_tip.clone(), cx)),
                ),
            )
            .when_some(error, |d, error| {
                d.child(
                    div()
                        .id(id("error"))
                        .test_support()
                        .text_size(m.text_xs)
                        .text_color(p.rose.hsla())
                        .child(error),
                )
            })
            .into_any_element()
    }
}
