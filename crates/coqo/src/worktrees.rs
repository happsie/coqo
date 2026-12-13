// SPDX-License-Identifier: Apache-2.0

//! The worktree strip and switcher (#92, #1230, ADR 0028): the row on the
//! window's ground over the sidebar and the dock that says which worktree
//! the window shows.
//!
//! Each worktree of a repository is its own workspace (files, chats,
//! terminals, git state, tabs), and the rail shows the repository once. The
//! strip names the project, then has one item per worktree that has a
//! workspace (the window's own lit in the rail's sage), each with its
//! branch and what its agents do; a click on one switches the window to
//! it. Its chevron opens the switcher's list of every worktree of the
//! repository (`git/worktrees`, so worktrees made outside Coqo are there
//! too) with its branch, its change count and what its agents do, and its
//! plus opens **New worktree…**. A window on Home, on a folder in no
//! repository or on nothing says so in the strip's place. From the list:
//!
//! - a **click** switches the window to that worktree's workspace (opening
//!   one on its folder the first time); the others' agents keep running;
//! - **New worktree…** asks for a branch name and a base, picked from a
//!   dropdown of the repository's branches (the current one by default; a
//!   typed tag or commit works too, #743), and adds it (`git/addWorktree`),
//!   then switches;
//! - the **trash** removes one (`git/removeWorktree`), never the main
//!   worktree and never forced: uncommitted changes stop it, and commits no
//!   other branch has need a confirmation.
//!
//! The palette's "Switch worktree" and "New worktree" open the list and
//! the form.
//!
//! **Live** (#359): worktrees made, removed or pruned outside Coqo (an
//! agent's `git worktree add`, Claude Code's `.claude/worktrees/*`, another
//! tool) reach `git/changes` as `worktrees`, and an open list fetches
//! itself again. Nothing opens or takes focus: a new worktree is a row,
//! and a click opens it as any other. A row a session of another worktree
//! is working in (a subagent's, [`SessionInfo::worktrees`]) says so:
//! "Claude working · from <chat>". The work stays that chat's, so the
//! project's rail button already counts it.
//!
//! **Fast** (#649 follow-up): counting the changes reads every worktree's
//! status, which on a large repository with many worktrees takes long (the
//! longest on macOS). The list asks for the worktrees alone first and
//! shows them, then asks again with the counts ([`with_counts_of`] keeps
//! the counts it showed until the new ones land). A switch to another
//! worktree of the same repository keeps the list, so the next open shows
//! it at once while it is fetched again.
//!
//! [`SessionInfo::worktrees`]: coqo_protocol::methods::agents::SessionInfo::worktrees

use coqo_protocol::methods::{
    agents::{AgentState, SessionInfo},
    git::{
        self as gm, AddWorktreeParams, Branch, GitChangeKind, RemoveWorktreeParams, RepoParams,
        Worktree, WorktreesParams, WorktreesResult,
    },
    workspace::WorkspaceInfo,
};
use coqo_ui::popup::{below, dropdown, popup};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, Context, ElementId, Entity, FontWeight, Global,
        InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _,
        Pixels, Point, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
        Styled as _, Subscription, Task, Window, anchored, div, prelude::FluentBuilder as _, px,
    },
    input::{PromptInput, PromptInputEvent},
    widgets::{
        ButtonKind, Icon, TestSupportExt as _, button_frame, field_frame, icon, menu_item, raised,
        section_label, strip_divider, strip_icon_button, strip_pill, strip_row, tooltip,
    },
};

use crate::{
    activity::AgentActivity,
    daemon::Daemon,
    git::model::{GitModel, GitModelEvent},
    inbox::Inbox,
    shell::rail::{Badge, Dot},
    workspace::{KnownWorkspaces, RailProject, Workspaces, WorkspacesEvent},
};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

coqo_ui::gpui::actions!(
    worktree,
    [
        /// Open the worktree switcher's list.
        SwitchWorktree,
        /// Open the switcher's "New worktree" form.
        NewWorktree,
    ]
);

/// Register the switcher's palette commands.
pub fn init(cx: &mut App) {
    crate::commands::register(
        cx,
        [
            crate::commands::Command::new(
                "worktree.switch",
                "Switch worktree",
                "Git",
                SwitchWorktree,
            ),
            crate::commands::Command::new("worktree.new", "New worktree", "Git", NewWorktree),
        ],
    );
}

/// The "New worktree" form.
struct NewForm {
    branch: Entity<PromptInput>,
    /// The base: a branch, or any ref typed in the picker; empty is `HEAD`.
    base: String,
    /// The base's dropdown, while it is open.
    picker: Option<BasePicker>,
    /// "Pull <base> first": bring the base up to date from its upstream
    /// before the worktree is made (#1305). Starts as
    /// `git.update_base_on_new_worktree` says.
    update_base: bool,
    _events: Vec<Subscription>,
}

/// The base dropdown of the "New worktree" form: a filter over the
/// branches.
struct BasePicker {
    filter: Entity<PromptInput>,
    _events: Subscription,
}

/// The bases the dropdown offers for `filter`: local branches, then remote
/// ones (never a remote's `HEAD`), those whose name holds `filter` (case
/// ignored).
pub fn base_choices<'a>(branches: &'a [Branch], filter: &str) -> Vec<&'a str> {
    let filter = filter.trim().to_lowercase();
    let mut picked: Vec<&Branch> = branches
        .iter()
        .filter(|b| !(b.remote && b.name.ends_with("/HEAD")))
        .filter(|b| filter.is_empty() || b.name.to_lowercase().contains(&filter))
        .collect();
    picked.sort_by_key(|b| b.remote);
    picked.into_iter().map(|b| b.name.as_str()).collect()
}

/// The base Enter picks for what was typed in the filter: the branch of
/// exactly that name, else the text as typed (a tag, a commit: the "Use"
/// row), else, with nothing typed, the first branch listed. Never a branch
/// that merely contains the text.
fn submitted_base(branches: &[Branch], typed: &str) -> String {
    let typed = typed.trim();
    if typed.is_empty() {
        return base_choices(branches, "")
            .first()
            .map(|b| (*b).to_owned())
            .unwrap_or_default();
    }
    base_choices(branches, typed)
        .into_iter()
        .find(|b| *b == typed)
        .unwrap_or(typed)
        .to_owned()
}

/// Why a worktree is locked (`git worktree lock`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockNote {
    /// The reason git has for it, if any.
    pub reason: Option<String>,
    /// The reason names a process that is alive: an agent is using the
    /// worktree right now.
    pub active: bool,
}

impl LockNote {
    fn of(wt: &Worktree) -> Option<Self> {
        wt.locked.then(|| Self {
            reason: wt.lock_reason.clone(),
            active: wt.lock_pid_alive,
        })
    }

    /// "Locked: <reason>", for a tooltip.
    fn tooltip(&self) -> String {
        match &self.reason {
            Some(reason) => format!("Locked: {reason}"),
            None => "Locked".to_owned(),
        }
    }

    /// The sentence a removal's confirmation starts with.
    fn warning(&self) -> String {
        let used = if self.active {
            "An agent is using it right now."
        } else {
            "An agent may still be using it."
        };
        match &self.reason {
            Some(reason) => format!("This worktree is locked: {reason}. {used}"),
            None => format!("This worktree is locked. {used}"),
        }
    }
}

/// A removal that needs the user: the worktree is locked, or has work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRemoval {
    pub path: String,
    pub name: String,
    pub changes: u32,
    pub unpushed: u32,
    /// Set for a locked worktree: confirming unlocks it, then removes it.
    pub locked: Option<LockNote>,
}

/// The worktree switcher of one window. See the module docs.
pub struct WorktreeSwitcher {
    workspaces: Entity<Workspaces>,
    git: Entity<GitModel>,
    open: bool,
    list: Option<WorktreesResult>,
    loading: bool,
    busy: bool,
    error: Option<String>,
    form: Option<NewForm>,
    /// Where the click that closed the base dropdown was, so the base
    /// button it landed on doesn't open it again.
    base_closed_by: Option<Point<Pixels>>,
    removal: Option<PendingRemoval>,
    _request: Option<Task<()>>,
    /// An add or a remove in flight. Apart from `_request`: a refresh must
    /// not drop its continuation (it resets `busy` and switches over).
    _mutation: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    /// A fetch of the list alone, for the strip while the list is closed.
    _strip_request: Option<Task<()>>,
    /// The strip's pills, which scroll when they don't fit.
    pills: ScrollHandle,
    /// The worktree the pills were last scrolled to (the lit one).
    scrolled_to: Option<String>,
    /// The Run button after the strip's divider (ADR 0066), set by the
    /// shell, which owns the dock it opens Run tabs in.
    run: Option<Entity<crate::run::RunButton>>,
    /// The list was set by [`Self::set_for_tests`]: the daemon's doesn't
    /// replace it.
    #[cfg(test)]
    fixed_for_tests: bool,
}

impl std::fmt::Debug for WorktreeSwitcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorktreeSwitcher")
            .field("open", &self.open)
            .field("list", &self.list.as_ref().map(|l| l.worktrees.len()))
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

/// The worktrees the user pinned, by folder: they sit first in the
/// switcher's list. A GPUI global, kept in a file of the UI's data dir.
#[derive(Debug, Clone, Default)]
pub struct PinnedWorktrees {
    paths: Vec<String>,
    /// Where they are kept, once set (tests keep them in memory).
    file: Option<std::path::PathBuf>,
}

impl Global for PinnedWorktrees {}

/// Keep the pinned worktrees in `file` (and load what is there). Call once
/// at start; tests leave it out.
pub fn keep_pinned_in(file: std::path::PathBuf, cx: &mut App) {
    let paths: Vec<String> = std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    cx.set_global(PinnedWorktrees {
        paths,
        file: Some(file),
    });
}

impl PinnedWorktrees {
    /// Whether the worktree at `path` is pinned.
    pub fn is_pinned(path: &str, cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|p| p.paths.iter().any(|q| q == path))
    }

    /// Pin the worktree at `path`, or unpin it when it is pinned.
    pub fn toggle(path: &str, cx: &mut App) {
        let this = cx.default_global::<Self>();
        match this.paths.iter().position(|q| q == path) {
            Some(ix) => {
                this.paths.remove(ix);
            }
            None => this.paths.push(path.to_owned()),
        }
        if let Some(file) = &this.file {
            let bytes = serde_json::to_vec(&this.paths).unwrap_or_default();
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).ok();
            }
            if let Err(err) = std::fs::write(file, bytes) {
                eprintln!("coqo: couldn't save the pinned worktrees: {err}");
            }
        }
    }
}

/// The worktrees the user hid from the strip, by folder (the pill's ×).
/// A hidden worktree is still in the list; showing it again in a window
/// brings its pill back. A GPUI global, kept in a file of the UI's data
/// dir, as the pins are.
#[derive(Debug, Clone, Default)]
pub struct HiddenWorktrees {
    paths: Vec<String>,
    /// Where they are kept, once set (tests keep them in memory).
    file: Option<std::path::PathBuf>,
}

impl Global for HiddenWorktrees {}

/// Keep the hidden worktrees in `file` (and load what is there). Call once
/// at start; tests leave it out.
pub fn keep_hidden_in(file: std::path::PathBuf, cx: &mut App) {
    let paths: Vec<String> = std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    cx.set_global(HiddenWorktrees {
        paths,
        file: Some(file),
    });
}

impl HiddenWorktrees {
    /// Whether the worktree at `path` is hidden from the strip.
    pub fn is_hidden(path: &str, cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|h| h.paths.iter().any(|q| q == path))
    }

    /// Hide the worktree at `path` from the strip, or show it again.
    pub fn set(path: &str, hidden: bool, cx: &mut App) {
        let this = cx.default_global::<Self>();
        let at = this.paths.iter().position(|q| q == path);
        match (at, hidden) {
            (None, true) => this.paths.push(path.to_owned()),
            (Some(ix), false) => {
                this.paths.remove(ix);
            }
            _ => return,
        }
        if let Some(file) = &this.file {
            let bytes = serde_json::to_vec(&this.paths).unwrap_or_default();
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).ok();
            }
            if let Err(err) = std::fs::write(file, bytes) {
                eprintln!("coqo: couldn't save the hidden worktrees: {err}");
            }
        }
    }
}

/// The list's order: pinned worktrees first, then the rest by when their
/// workspace was last opened (`last_used`, newest first; 0 for one never
/// opened). Ties keep the order git listed them in.
pub fn ordered(
    worktrees: &[Worktree],
    is_pinned: impl Fn(&str) -> bool,
    last_used: impl Fn(&str) -> i64,
) -> Vec<Worktree> {
    let mut list = worktrees.to_vec();
    list.sort_by_key(|wt| (!is_pinned(&wt.path), std::cmp::Reverse(last_used(&wt.path))));
    list
}

/// The folder name of `path`, which names a worktree in the list.
fn folder_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
        .to_owned()
}

impl WorktreeSwitcher {
    pub fn new(
        workspaces: Entity<Workspaces>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let git = GitModel::for_window(window, cx);
        coqo_ui::dismiss::on_window_deactivated(cx, |this, cx| {
            this.close(cx);
        });
        let mut subscriptions = vec![
            cx.observe(&git, |_, _, cx| cx.notify()),
            // Worktrees made or removed anywhere: list them again.
            cx.subscribe(&git, |this, _, event, cx| {
                if let GitModelEvent::Changed { root, kinds } = event
                    && kinds.contains(&GitChangeKind::Worktrees)
                    && this.repo(cx).is_some_and(|r| r.root == *root)
                    && !this.busy
                {
                    if this.open {
                        this.refresh(cx);
                    } else {
                        this.fetch_for_strip(cx);
                    }
                }
            }),
            cx.subscribe(&workspaces, |this, workspaces, event, cx| {
                if *event == WorkspacesEvent::CurrentChanged {
                    // Another worktree of the same repository lists the
                    // same worktrees: keep them to show at once.
                    let root = workspaces
                        .read(cx)
                        .current()
                        .and_then(|w| w.roots.first().map(|r| r.path.clone()));
                    let same_repo = this.list.as_ref().is_some_and(|l| {
                        root.is_some_and(|root| l.worktrees.iter().any(|w| w.path == root))
                    });
                    if !same_repo {
                        this.list = None;
                    }
                    this.removal = None;
                    this.error = None;
                    if this.open {
                        this.refresh(cx);
                    } else {
                        this.fetch_for_strip(cx);
                    }
                    cx.notify();
                }
            }),
        ];
        if let Some(known) = KnownWorkspaces::global(cx) {
            subscriptions.push(cx.observe(&known, |_, _, cx| cx.notify()));
        }
        // Pull requests shown or not (#1231), and its count.
        subscriptions.push(cx.observe(&workspaces, |_, _, cx| cx.notify()));
        if let Some(inbox) = Inbox::global(cx) {
            subscriptions.push(cx.observe(&inbox, |_, _, cx| cx.notify()));
        }
        if let Some(activity) = AgentActivity::global(cx) {
            subscriptions.push(cx.observe(&activity, |_, _, cx| cx.notify()));
        }
        // The pills show what their worktrees run.
        if let Some(runs) = crate::run::RunActivity::global(cx) {
            subscriptions.push(cx.observe(&runs, |_, _, cx| cx.notify()));
        }
        let mut this = Self {
            workspaces,
            git,
            open: false,
            list: None,
            loading: false,
            busy: false,
            error: None,
            form: None,
            base_closed_by: None,
            removal: None,
            _request: None,
            _mutation: None,
            _subscriptions: subscriptions,
            _strip_request: None,
            pills: ScrollHandle::new(),
            scrolled_to: None,
            run: None,
            #[cfg(test)]
            fixed_for_tests: false,
        };
        this.fetch_for_strip(cx);
        this
    }

    /// Show `button` after the strip's divider.
    pub fn set_run_button(
        &mut self,
        button: Entity<crate::run::RunButton>,
        cx: &mut Context<Self>,
    ) {
        self.run = Some(button);
        cx.notify();
    }

    /// The Run button, once the shell set it.
    pub fn run_button(&self) -> Option<&Entity<crate::run::RunButton>> {
        self.run.as_ref()
    }

    /// Fetch the worktrees alone (no change counts, which are slow on a
    /// large repository), so the strip knows their branches while the list
    /// is closed. An open list fetches its own ([`Self::refresh`]).
    fn fetch_for_strip(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.fixed_for_tests {
            return;
        }
        let (Some(repo), Some(daemon)) = (self.repo(cx), Self::daemon(cx)) else {
            return;
        };
        let root = self.current(cx).map(|w| root_of(&w));
        let listed = daemon.read(cx).request::<gm::Worktrees>(WorktreesParams {
            changes: false,
            ..repo.into()
        });
        self._strip_request = Some(cx.spawn(async move |this, cx| {
            let Ok(list) = listed.await else {
                return;
            };
            this.update(cx, |this, cx| {
                // Still the window's repository (no switch to another one
                // since it was asked).
                let now = this.current(cx).map(|w| root_of(&w));
                if now == root && list.worktrees.iter().any(|w| Some(&w.path) == now.as_ref()) {
                    this.list = Some(with_counts_of(list, this.list.as_ref()));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn current(&self, cx: &App) -> Option<WorkspaceInfo> {
        self.workspaces.read(cx).current().cloned()
    }

    /// The current workspace and its first root, when it is in a repository.
    fn repo(&self, cx: &App) -> Option<RepoParams> {
        let current = self.current(cx)?;
        current.project.as_ref()?;
        Some(RepoParams {
            workspace: current.id.clone(),
            root: current.roots.first()?.id,
        })
    }

    fn daemon(cx: &App) -> Option<Entity<Daemon>> {
        Daemon::global(cx).filter(|d| d.read(cx).is_connected())
    }

    /// Whether the list is open.
    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The worktrees last listed.
    pub fn worktrees(&self) -> &[Worktree] {
        self.list.as_ref().map_or(&[], |l| &l.worktrees)
    }

    /// Whether a list, an add or a remove is in flight.
    #[cfg(test)]
    pub fn is_busy(&self) -> bool {
        self.loading || self.busy
    }

    /// Why the last request failed.
    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// A removal waiting for the user.
    #[cfg(test)]
    pub fn pending_removal(&self) -> Option<&PendingRemoval> {
        self.removal.as_ref()
    }

    /// The form's branch field, while it is open.
    #[cfg(test)]
    pub fn form_branch(&self) -> Option<Entity<PromptInput>> {
        self.form.as_ref().map(|f| f.branch.clone())
    }

    /// The form's base, while it is open.
    #[cfg(test)]
    pub fn form_base(&self) -> Option<&str> {
        self.form.as_ref().map(|f| f.base.as_str())
    }

    /// The base dropdown's filter, while it is open.
    #[cfg(test)]
    pub fn base_filter(&self) -> Option<Entity<PromptInput>> {
        self.form
            .as_ref()
            .and_then(|f| Some(f.picker.as_ref()?.filter.clone()))
    }

    /// Open the list (and fetch it), or close it.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.close(cx);
        } else {
            self.open_list(cx);
        }
    }

    /// Open the list and fetch it.
    pub fn open_list(&mut self, cx: &mut Context<Self>) {
        if self.repo(cx).is_none() {
            return;
        }
        self.open = true;
        self.refresh(cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.form = None;
        self.removal = None;
        self.error = None;
        cx.notify();
    }

    /// Fetch the list again (`git/worktrees`).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        // The list's own listing supersedes one the strip asked for
        // earlier, which could land after it and show older worktrees.
        self._strip_request = None;
        #[cfg(test)]
        if self.fixed_for_tests {
            return;
        }
        let (Some(repo), Some(daemon)) = (self.repo(cx), Self::daemon(cx)) else {
            return;
        };
        // Both at once: the list alone comes back in a few ms, the counts
        // after every worktree's status.
        let (listed, counted) = {
            let daemon = daemon.read(cx);
            let listed = daemon.request::<gm::Worktrees>(WorktreesParams {
                changes: false,
                ..repo.clone().into()
            });
            (listed, daemon.request::<gm::Worktrees>(repo.into()))
        };
        self.loading = true;
        self._request = Some(cx.spawn(async move |this, cx| {
            let listed = listed.await;
            let shown = this.update(cx, |this, cx| {
                cx.notify();
                this.show_listed(listed, false)
            });
            if !matches!(shown, Ok(true)) {
                return;
            }
            let counted = counted.await;
            this.update(cx, |this, cx| {
                this.show_listed(counted, true);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Show a `git/worktrees` answer, `done` when it is the last one of a
    /// [`refresh`](Self::refresh). Whether it was shown (not an error).
    fn show_listed(
        &mut self,
        result: Result<WorktreesResult, crate::daemon::DaemonError>,
        done: bool,
    ) -> bool {
        match result {
            Ok(list) => {
                self.list = Some(with_counts_of(list, self.list.as_ref()));
                self.loading &= !done;
                true
            }
            Err(err) => {
                self.loading = false;
                self.error = Some(format!("Couldn't list the worktrees: {err}"));
                false
            }
        }
    }

    /// Switch the window to the worktree at `path`: its workspace, or a new
    /// one on its folder.
    pub fn select(&mut self, path: &str, cx: &mut Context<Self>) {
        let known = KnownWorkspaces::global(cx)
            .and_then(|k| k.read(cx).on_folder(path).map(|w| w.id.clone()));
        self.close(cx);
        self.workspaces.update(cx, |w, cx| match known {
            Some(id) => w.switch_to(id, cx),
            None => w.open_path(path.into(), cx),
        });
    }

    /// Open the "New worktree" form, its base set to the current branch.
    pub fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.repo(cx).is_none() {
            return;
        }
        if !self.open {
            self.open = true;
            self.refresh(cx);
        }
        self.removal = None;
        let base = self
            .git
            .read(cx)
            .roots()
            .first()
            .and_then(|r| r.status.as_ref()?.head.branch.clone())
            .unwrap_or_default();
        let workspace = self.current(cx).map(|w| w.id);
        let update_base = crate::settings::get(cx)
            .value(
                crate::settings::UPDATE_BASE_ON_NEW_WORKTREE,
                workspace.as_ref(),
            )
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let branch = cx.new(|cx| PromptInput::new("Branch name", 1, 1, window, cx));
        let events = vec![cx.subscribe(&branch, |this, _, event, cx| match event {
            PromptInputEvent::Submit => this.create(cx),
            PromptInputEvent::Cancel => {
                this.form = None;
                cx.notify();
            }
            _ => {}
        })];
        let focus = coqo_ui::gpui::Focusable::focus_handle(branch.read(cx), cx);
        window.focus(&focus, cx);
        self.form = Some(NewForm {
            branch,
            base,
            picker: None,
            update_base,
            _events: events,
        });
        cx.notify();
    }

    /// The branches of the window's repository, as the git model has them.
    fn branches(&self, cx: &App) -> Vec<Branch> {
        self.git
            .read(cx)
            .roots()
            .first()
            .map(|r| r.branches.clone())
            .unwrap_or_default()
    }

    /// Open the form's base dropdown, or close it.
    pub fn toggle_base_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else {
            return;
        };
        if form.picker.take().is_some() {
            let focus = coqo_ui::gpui::Focusable::focus_handle(form.branch.read(cx), cx);
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        let filter = cx.new(|cx| PromptInput::new("Filter, or type a ref", 1, 1, window, cx));
        let events = cx.subscribe_in(
            &filter,
            window,
            |this, input, event, window, cx| match event {
                PromptInputEvent::Submit => {
                    let typed = input.read(cx).text(cx).trim().to_owned();
                    let branches = this.branches(cx);
                    let base = submitted_base(&branches, &typed);
                    if !base.is_empty() {
                        this.pick_base(base, window, cx);
                    }
                }
                PromptInputEvent::Cancel => this.toggle_base_picker(window, cx),
                PromptInputEvent::Changed => cx.notify(),
                PromptInputEvent::Key(_) | PromptInputEvent::PasteImage => {}
            },
        );
        let focus = coqo_ui::gpui::Focusable::focus_handle(filter.read(cx), cx);
        window.focus(&focus, cx);
        form.picker = Some(BasePicker {
            filter,
            _events: events,
        });
        cx.notify();
    }

    /// Close the form's base dropdown, if it is open.
    pub fn close_base_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.as_ref().is_some_and(|f| f.picker.is_some()) {
            self.toggle_base_picker(window, cx);
        }
    }

    /// Make `base` the form's base and close its dropdown.
    pub fn pick_base(&mut self, base: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else {
            return;
        };
        form.base = base;
        form.picker = None;
        let focus = coqo_ui::gpui::Focusable::focus_handle(form.branch.read(cx), cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Whether the form's "Pull <base> first" is ticked, while it is open.
    #[cfg(test)]
    pub fn form_update_base(&self) -> Option<bool> {
        self.form.as_ref().map(|f| f.update_base)
    }

    /// Tick or untick the form's "Pull <base> first".
    pub fn toggle_update_base(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            form.update_base = !form.update_base;
            cx.notify();
        }
    }

    /// Add the worktree the form describes, then switch to it.
    pub fn create(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        let branch = form.branch.read(cx).text(cx).trim().to_owned();
        let base = form.base.trim().to_owned();
        let update_base = form.update_base && !base.is_empty();
        if branch.is_empty() || self.busy {
            return;
        }
        let (Some(repo), Some(daemon)) = (self.repo(cx), Self::daemon(cx)) else {
            return;
        };
        let added = daemon
            .read(cx)
            .request::<gm::AddWorktree>(AddWorktreeParams {
                workspace: repo.workspace,
                root: repo.root,
                branch,
                base: (!base.is_empty()).then_some(base),
                path: None,
                update_base,
            });
        self.busy = true;
        self.error = None;
        cx.notify();
        self._mutation = Some(cx.spawn(async move |this, cx| {
            let result = added.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(added) => {
                        this.close(cx);
                        let id = added.workspace.id;
                        this.workspaces.update(cx, |w, cx| w.switch_to(id, cx));
                    }
                    Err(err) => this.error = Some(format!("Couldn't add the worktree: {err}")),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Remove the worktree at `path` (`confirm`: although it has commits no
    /// other branch has). Work in it asks the user first.
    pub fn remove(&mut self, path: &str, confirm: bool, cx: &mut Context<Self>) {
        self.remove_with(path, confirm, None, cx);
    }

    /// The trash button of a row: a worktree with no lock goes (or asks
    /// about its work) at once; a locked one asks first, since an agent may
    /// be using it.
    fn ask_remove(&mut self, wt: &Worktree, cx: &mut Context<Self>) {
        match LockNote::of(wt) {
            None => self.remove(&wt.path, false, cx),
            Some(lock) => {
                self.error = None;
                self.removal = Some(PendingRemoval {
                    name: folder_name(&wt.path),
                    path: wt.path.clone(),
                    changes: wt.changes.unwrap_or(0),
                    unpushed: 0,
                    locked: Some(lock),
                });
                cx.notify();
            }
        }
    }

    /// [`remove`](Self::remove); with `lock` the worktree is locked and
    /// the user has confirmed unlocking it (the daemon still checks its
    /// work first, and never forces).
    fn remove_with(
        &mut self,
        path: &str,
        confirm: bool,
        lock: Option<LockNote>,
        cx: &mut Context<Self>,
    ) {
        let (Some(repo), Some(daemon)) = (self.repo(cx), Self::daemon(cx)) else {
            return;
        };
        if self.busy {
            return;
        }
        let current_path = self
            .current(cx)
            .and_then(|c| c.roots.first().map(|r| r.path.clone()));
        let main = self
            .list
            .as_ref()
            .and_then(|l| l.worktrees.iter().find(|w| w.main))
            .map(|w| w.path.clone());
        let removed = daemon
            .read(cx)
            .request::<gm::RemoveWorktree>(RemoveWorktreeParams {
                workspace: repo.workspace,
                root: repo.root,
                path: path.to_owned(),
                confirm,
                unlock: lock.is_some(),
            });
        let path = path.to_owned();
        self.busy = true;
        self.error = None;
        cx.notify();
        self._mutation = Some(cx.spawn(async move |this, cx| {
            let result = removed.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(r) if r.removed => {
                        this.removal = None;
                        // The window's own worktree went: show the main one.
                        if current_path.as_deref() == Some(path.as_str())
                            && let Some(main) = main
                        {
                            this.select(&main, cx);
                        } else {
                            this.refresh(cx);
                        }
                    }
                    Ok(r) => {
                        this.removal = Some(PendingRemoval {
                            name: folder_name(&path),
                            path,
                            changes: r.changes,
                            unpushed: r.unpushed,
                            locked: lock,
                        });
                    }
                    Err(err) => {
                        this.removal = None;
                        this.error = Some(format!("Couldn't remove the worktree: {err}"));
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Show `list`, open or not, without asking the daemon, for
    /// screenshots. It stays: the daemon's list, from a listing already on
    /// its way or from the refresh when the git model starts following
    /// changes (it treats everything as changed once), doesn't replace it
    /// (#637).
    #[cfg(test)]
    pub fn set_for_tests(&mut self, list: WorktreesResult, open: bool, cx: &mut Context<Self>) {
        self.fixed_for_tests = true;
        self._request = None;
        // Nor does a strip listing already on its way (#1241).
        self._strip_request = None;
        self.loading = false;
        self.list = Some(list);
        self.open = open;
        cx.notify();
    }

    /// Click the trash of row `ix`, for screenshots.
    #[cfg(test)]
    pub fn ask_remove_for_tests(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(wt) = self.ordered_worktrees(cx).get(ix).cloned() {
            self.ask_remove(&wt, cx);
        }
    }

    fn cancel_removal(&mut self, cx: &mut Context<Self>) {
        self.removal = None;
        cx.notify();
    }
}

/// `fresh`, each worktree it has no count for keeping the one `shown` had
/// for the same folder: the list asked for without counts shows the old
/// counts until the new ones land, not none.
pub fn with_counts_of(
    mut fresh: WorktreesResult,
    shown: Option<&WorktreesResult>,
) -> WorktreesResult {
    let Some(shown) = shown else {
        return fresh;
    };
    for wt in fresh
        .worktrees
        .iter_mut()
        .filter(|w| w.changes.is_none() && !w.prunable)
    {
        wt.changes = shown
            .worktrees
            .iter()
            .find(|old| old.path == wt.path)
            .and_then(|old| old.changes);
    }
    fresh
}

/// A session of another worktree working in this one: its state, and
/// "Claude working · from <chat>" (#359).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visitor {
    pub state: AgentState,
    pub label: String,
}

/// The busy session that went to the worktree at `path` last, among
/// `sessions`.
pub fn visitor<'a>(
    sessions: impl IntoIterator<Item = &'a SessionInfo>,
    path: &str,
) -> Option<Visitor> {
    let (info, _) = sessions
        .into_iter()
        .filter(|s| !s.closed && !matches!(s.state, AgentState::Idle | AgentState::Done))
        .filter_map(|s| {
            let since = s.worktrees.iter().find(|w| w.path == path)?.since;
            Some((s, since))
        })
        .max_by(|(a, x), (b, y)| x.cmp(y).then(b.id.cmp(&a.id)))?;
    let agent = crate::providers::provider_name(Some(&info.provider), &Default::default());
    let doing = match info.state {
        AgentState::NeedsInput | AgentState::NeedsPermission | AgentState::Blocked => "waiting",
        AgentState::Error => "failed",
        _ => "working",
    };
    let title = info
        .title
        .clone()
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "New chat".into());
    Some(Visitor {
        state: info.state,
        label: format!("{agent} {doing} · from {title}"),
    })
}

/// An agent-state dot for a worktree's row, as the rail draws them.
/// What the worktree at `path` runs (ADR 0066), for its pill.
fn runs_of(path: &str, cx: &App) -> Option<crate::run::activity::PillRuns> {
    let id = KnownWorkspaces::global(cx)?
        .read(cx)
        .on_folder(path)
        .map(|w| w.id.clone())?;
    crate::run::activity::PillRuns::of(&id, cx)
}

/// The size of a pill's run glyph.
const RUN_GLYPH: f32 = 12.;

fn state_of(path: &str, cx: &App) -> (Option<Badge>, Option<Dot>) {
    let id =
        KnownWorkspaces::global(cx).and_then(|k| k.read(cx).on_folder(path).map(|w| w.id.clone()));
    let activity = match (id, AgentActivity::global(cx)) {
        (Some(id), Some(a)) => a.read(cx).of(&id.0),
        _ => Default::default(),
    };
    (Badge::of(activity), Dot::of(activity))
}

/// One worktree on the strip: a worktree of the window's project that has
/// a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StripItem {
    /// The worktree's folder.
    pub path: String,
    /// Its branch, `detached at …`, or (before git has answered) the
    /// folder's name.
    pub branch: String,
    /// The repository's own checkout.
    pub main: bool,
    /// The window shows it.
    pub shown: bool,
    /// Its changed files, once counted.
    pub changes: Option<u32>,
}

/// The strip's order of `workspaces` (one project's, one per folder): the
/// main worktree's first (its folder is `main`), then the pinned ones, then
/// the rest in the order they were first opened, so nothing moves on a
/// switch.
pub fn strip_order(
    mut workspaces: Vec<WorkspaceInfo>,
    main: Option<&str>,
    is_pinned: impl Fn(&str) -> bool,
) -> Vec<WorkspaceInfo> {
    workspaces.sort_by_cached_key(|w| {
        let path = root_of(w);
        (
            Some(path.as_str()) != main,
            !is_pinned(&path),
            w.created_at,
            w.id.0.clone(),
        )
    });
    workspaces
}

/// A workspace's first root, which names its worktree.
fn root_of(w: &WorkspaceInfo) -> String {
    w.roots.first().map(|r| r.path.clone()).unwrap_or_default()
}

/// What a worktree's agents do, as its list row and strip item show it.
fn agent_state(path: &str, p: &coqo_ui::Palette, cx: &App) -> Option<(coqo_ui::Rgb, &'static str)> {
    match state_of(path, cx) {
        (Some(Badge::Waiting(_)), _) => Some((p.sand, "waiting")),
        (Some(Badge::Error), _) => Some((p.rose, "failed")),
        (None, Some(Dot::Working)) => Some((p.blue, "working")),
        (None, Some(Dot::Done)) => Some((p.sage, "done")),
        (None, None) => None,
    }
}

/// A worktree's branch, `detached at …` or `no commits`.
fn branch_label(wt: &Worktree) -> String {
    wt.branch.clone().unwrap_or_else(|| match &wt.head {
        Some(oid) => format!("detached at {}", &oid[..oid.len().min(7)]),
        None => "no commits".into(),
    })
}

impl Render for WorktreeSwitcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = strip_row(cx).id("worktree-strip").relative();
        // Pull requests takes over the strip, as Home does (#1231).
        if self.workspaces.read(cx).shows_pull_requests() {
            return row
                .child(render_pull_requests(cx))
                .test_support()
                .into_any_element();
        }
        let row = match self.current(cx) {
            None => row.child(render_no_workspace(cx)),
            Some(current) if current.home => row.child(render_home(cx)),
            // A folder in no repository runs its configurations too.
            Some(current) if current.project.is_none() => row
                .child(render_folder(&current, cx))
                .when_some(self.run.clone(), |row, run| {
                    row.child(strip_divider(cx)).child(run)
                }),
            Some(current) => self.render_strip(row, &current, window, cx),
        };
        row.test_support().into_any_element()
    }
}

/// The most of the strip the project's name takes; a longer one ends in an
/// ellipsis, whole in its tooltip.
const NAME_MAX: Pixels = px(200.);

/// The soft fade at a cut edge of the strip's scrolled items, as the
/// rail's project list has.
const FADE: Pixels = px(18.);

/// The list's width: a row's name, branch and agents, its changes, pin,
/// lock and remove button.
const LIST_WIDTH: f32 = 400.;

/// The text "main worktree" says on the main worktree's pill.
const MAIN_LABEL: &str = "main worktree";

/// The room the strip has for its pills, with `name` the project's name:
/// the window less its padding, the rail, the strip's padding, the name and
/// its chevron, and the all-worktrees chevron and the divider.
fn pill_room(name: &str, window: &Window, cx: &App) -> Pixels {
    let m = &cx.tokens().metrics;
    let name = text_width(name, true, m.text_md, window).min(NAME_MAX) + px(4.);
    let gaps = px(2.) * 4.;
    window.viewport_size().width
        - m.gap * 3.
        - m.rail_width
        - px(12.)
        - name
        - px(13.)
        - px(4.)
        - m.strip_item
        - px(9.)
        - gaps
}

/// The width of `text` at `size`, semibold when `bold`.
fn text_width(text: &str, bold: bool, size: Pixels, window: &Window) -> Pixels {
    let mut run = window.text_style().to_run(text.len());
    if bold {
        run.font.weight = FontWeight::SEMIBOLD;
    }
    window
        .text_system()
        .shape_line(text.to_owned().into(), size, &[run], None)
        .width
}

/// A strip pill's natural width: its padding, branch icon, branch (at most
/// `strip_pill_max`), "main worktree" when `label`, and its state.
pub fn pill_width(item: &StripItem, label: bool, window: &Window, cx: &App) -> Pixels {
    use coqo_ui::widgets::{STRIP_PILL_GAP, STRIP_PILL_PAD};
    let m = &cx.tokens().metrics;
    let gap = px(STRIP_PILL_GAP);
    let mut width = px(STRIP_PILL_PAD * 2.)
        + px(14.)
        + gap
        + text_width(&item.branch, item.shown, m.text_md, window).min(m.strip_pill_max);
    if item.main && label {
        width += gap + text_width(MAIN_LABEL, false, m.text_md, window);
    }
    if runs_of(&item.path, cx).is_some() {
        width += gap + px(RUN_GLYPH);
    }
    let (badge, dot) = state_of(&item.path, cx);
    match (badge, dot) {
        (Some(Badge::Waiting(n)), _) => {
            let count = if n > 9 {
                "9+".to_owned()
            } else {
                n.to_string()
            };
            let text = text_width(&count, true, m.text_badge, window) + px(8.);
            width += gap + text.max(m.badge_height);
        }
        (Some(Badge::Error), _) | (None, Some(_)) => width += gap + px(7.),
        (None, None) => {}
    }
    if hideable(item) {
        width += gap + px(HIDE_SIZE);
    }
    width
}

/// The size of a pill's hide cross.
const HIDE_SIZE: f32 = 16.;

/// Whether a pill has the hide cross: not the main worktree, not the one
/// the window shows.
fn hideable(item: &StripItem) -> bool {
    !item.main && !item.shown
}

/// Whether the pills show "main worktree": while they all fit in `room`
/// with it. It is the first thing to go; then the pills scroll.
pub fn main_label_fits(items: &[StripItem], room: Pixels, window: &Window, cx: &App) -> bool {
    let need: Pixels = items
        .iter()
        .map(|i| pill_width(i, true, window, cx))
        .fold(px(0.), |a, b| a + b)
        + px(2.) * items.len().saturating_sub(1) as f32;
    need <= room
}

/// The project's (or a folder's) name at the strip's start: semibold
/// `text`, whole in its tooltip.
fn render_name(name: SharedString, cx: &App) -> AnyElement {
    let p = &cx.tokens().palette;
    div()
        .id("workspace-name")
        .aria_label(name.clone())
        .test_support()
        .flex_none()
        .max_w(NAME_MAX)
        .pr(px(4.))
        .overflow_hidden()
        .text_ellipsis()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text.hsla())
        .tooltip({
            let name = name.clone();
            move |_, cx| tooltip(name.clone(), cx)
        })
        .child(name)
        .into_any_element()
}

/// A window on a folder in no repository: its icon and name in the
/// strip's place (it has no worktrees to switch).
fn render_folder(current: &WorkspaceInfo, cx: &App) -> AnyElement {
    let p = &cx.tokens().palette;
    let name: SharedString = current.name.clone().into();
    div()
        .id("folder-header")
        .test_support()
        .flex()
        .items_center()
        .gap(px(7.))
        .min_w_0()
        .child(icon(Icon::Folder, px(14.), p.text_muted.hsla()))
        .child(render_name(name, cx))
        .into_any_element()
}

/// A window with no workspace says so in the strip's place (the window has
/// no top bar to say it, #1163).
fn render_no_workspace(cx: &App) -> AnyElement {
    let p = &cx.tokens().palette;
    div()
        .id("no-workspace-header")
        .test_support()
        .flex()
        .items_center()
        .child(
            div()
                .id("workspace-name")
                .aria_label("No workspace open")
                .test_support()
                .text_color(p.text_subtle.hsla())
                .child("No workspace open"),
        )
        .into_any_element()
}

/// The Home window: **Home** with a house glyph in the strip's place (Home
/// has no worktrees; `design/home.md`).
fn render_home(cx: &App) -> AnyElement {
    let p = &cx.tokens().palette;
    div()
        .id("home-header")
        .test_support()
        .flex()
        .items_center()
        .gap(px(7.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text.hsla())
        .child(icon(Icon::Home, px(14.), p.text_muted.hsla()))
        .child("Home")
        .into_any_element()
}

/// The text of the Pull requests place's strip.
const PULL_REQUESTS: &str = "Pull requests";

/// The window shows Pull requests (#1231, ADR 0063): the pull-request
/// glyph, **Pull requests** and the count of review requests (as the
/// rail's button) in the strip's place, as Home's row says "Home".
fn render_pull_requests(cx: &App) -> AnyElement {
    let t = cx.tokens();
    let p = &t.palette;
    let light = t.appearance == coqo_ui::Appearance::Light;
    let waiting = Inbox::global(cx).map_or(0, |i| i.read(cx).review_requested());
    let count = if waiting > 99 {
        "99+".to_owned()
    } else {
        waiting.to_string()
    };
    div()
        .id("pull-requests-header")
        .aria_label(PULL_REQUESTS)
        .test_support()
        .flex()
        .items_center()
        .gap(px(7.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text.hsla())
        .child(icon(Icon::GitPullRequest, px(14.), p.text_muted.hsla()))
        .child(PULL_REQUESTS)
        .children((waiting > 0).then(|| {
            coqo_ui::widgets::badge(count, p.sand, cx)
                // As the rail's badges: dark text on sand in the dark
                // appearance, light in the light one.
                .when(light, |b| b.text_color(p.panel_raised.hsla()))
                .id("pull-requests-count")
                .test_support()
        }))
        .into_any_element()
}

impl WorktreeSwitcher {
    /// The worktrees of the window's project that have a workspace, in the
    /// strip's order ([`strip_order`]). Empty outside a repository.
    pub fn strip_items(&self, cx: &App) -> Vec<StripItem> {
        let Some(current) = self.current(cx) else {
            return Vec::new();
        };
        let Some(project) = current.project.clone() else {
            return Vec::new();
        };
        let shown_path = root_of(&current);
        let mut workspaces: Vec<WorkspaceInfo> = vec![current.clone()];
        if let Some(known) = KnownWorkspaces::global(cx) {
            for w in known.read(cx).all() {
                let same = w.project.as_ref().is_some_and(|p| p.id == project.id);
                if same && !w.home && !workspaces.iter().any(|o| root_of(o) == root_of(w)) {
                    workspaces.push(w.clone());
                }
            }
        }
        // One the user hid leaves, unless the window shows it.
        workspaces.retain(|w| {
            let path = root_of(w);
            path == shown_path || !HiddenWorktrees::is_hidden(&path, cx)
        });
        // A worktree git no longer has (removed outside Coqo) leaves.
        let listed = self.worktrees();
        if !listed.is_empty() {
            workspaces.retain(|w| {
                let path = root_of(w);
                path == shown_path || listed.iter().any(|wt| wt.path == path)
            });
        }
        let main = project
            .main_worktree
            .clone()
            .or_else(|| listed.iter().find(|w| w.main).map(|w| w.path.clone()));
        let live_branch = self
            .git
            .read(cx)
            .roots()
            .first()
            .and_then(|r| r.head_label());
        strip_order(workspaces, main.as_deref(), |path| {
            PinnedWorktrees::is_pinned(path, cx)
        })
        .into_iter()
        .map(|w| {
            let path = root_of(&w);
            let wt = listed.iter().find(|wt| wt.path == path);
            let shown = path == shown_path;
            let branch = match (shown, &live_branch, wt) {
                (true, Some(live), _) => live.clone(),
                (_, _, Some(wt)) => branch_label(wt),
                _ => folder_name(&path),
            };
            StripItem {
                main: main.as_deref() == Some(path.as_str()) || wt.is_some_and(|wt| wt.main),
                changes: wt.and_then(|wt| wt.changes),
                path,
                branch,
                shown,
            }
        })
        .collect()
    }

    /// The project's name as its rail button has it.
    fn project_name(&self, current: &WorkspaceInfo, cx: &App) -> String {
        let Some(project) = &current.project else {
            return current.name.clone();
        };
        let mut list = vec![current.clone()];
        if let Some(known) = KnownWorkspaces::global(cx) {
            list.extend(
                known
                    .read(cx)
                    .all()
                    .iter()
                    .filter(|w| w.project.as_ref().is_some_and(|p| p.id == project.id))
                    .filter(|w| w.id != current.id)
                    .cloned(),
            );
        }
        RailProject::group(&list)
            .into_iter()
            .next()
            .map_or_else(|| project.name.clone(), |g| g.name)
    }

    /// The strip of a window on a worktree: the project's name, a chevron,
    /// one pill per worktree with a workspace, the button that opens the
    /// whole list, the plus for a new worktree, then a divider and the room
    /// after it. The pills keep their width; when they don't fit, "main
    /// worktree" goes first, then they scroll between the name and the
    /// chevron, which stay.
    fn render_strip(
        &mut self,
        row: coqo_ui::gpui::Stateful<coqo_ui::gpui::Div>,
        current: &WorkspaceInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> coqo_ui::gpui::Stateful<coqo_ui::gpui::Div> {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let name = self.project_name(current, cx);
        // Showing a hidden worktree brings its pill back for good.
        let root = root_of(current);
        if HiddenWorktrees::is_hidden(&root, cx) {
            HiddenWorktrees::set(&root, false, cx);
        }
        let items = self.strip_items(cx);
        let run_width = self
            .run
            .as_ref()
            .map_or(px(0.), |run| run.read(cx).width(window, cx));
        let room = pill_room(&name, window, cx) - run_width;
        let label = main_label_fits(&items, room, window, cx);
        // The lit pill comes into view when the window switches.
        let shown = items.iter().position(|i| i.shown);
        let shown_path = shown.map(|ix| items[ix].path.clone());
        if shown_path != self.scrolled_to {
            if let Some(ix) = shown {
                self.pills.scroll_to_item(ix);
            }
            self.scrolled_to = shown_path;
        }
        let pills: Vec<AnyElement> = items
            .into_iter()
            .enumerate()
            .map(|(ix, item)| self.render_item(ix, item, label, cx))
            .collect();
        let list = self.open.then(|| {
            // What the card spends on rows: the window less the card's
            // header, footer, form or removal card and the strip above it.
            let rows = (window.viewport_size().height - px(260.)).clamp(px(96.), px(360.));
            self.render_list(&root, rows, cx)
        });
        // A soft fade over each edge the pills are cut at.
        let view = self.pills.bounds().size.width;
        let at = self.pills.offset().x;
        let max = self.pills.max_offset().x;
        let cut_left = view > px(0.) && at < px(-0.5);
        let cut_right = view > px(0.) && max > px(0.5) && at > -max + px(0.5);
        let fade = |id: &'static str, left: bool| {
            let mut clear = p.ground.hsla();
            clear.a = 0.;
            let (from, to) = if left {
                (p.ground.hsla(), clear)
            } else {
                (clear, p.ground.hsla())
            };
            div()
                .id(id)
                .test_support()
                .absolute()
                .top_0()
                .bottom_0()
                .w(FADE)
                .when(left, |d| d.left_0())
                .when(!left, |d| d.right_0())
                .bg(coqo_ui::gpui::linear_gradient(
                    90.,
                    coqo_ui::gpui::linear_color_stop(from, 0.),
                    coqo_ui::gpui::linear_color_stop(to, 1.),
                ))
        };
        row.child(render_name(name.into(), cx))
            .child(icon(Icon::ChevronRight, px(13.), p.text_subtle.hsla()).flex_none())
            .child(
                div()
                    .id("worktree-items-area")
                    .relative()
                    .flex()
                    .min_w_0()
                    .ml(px(4.))
                    .h(m.strip_height)
                    .child(
                        div()
                            .id("worktree-items")
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .min_w_0()
                            .h(m.strip_height)
                            .overflow_x_scroll()
                            .track_scroll(&self.pills)
                            .children(pills),
                    )
                    .when(cut_left, |a| a.child(fade("worktree-fade-left", true)))
                    .when(cut_right, |a| a.child(fade("worktree-fade-right", false))),
            )
            .child(
                // The list hangs under the chevron that opens it, kept in
                // the window.
                div()
                    .relative()
                    .flex_none()
                    .child(
                        strip_icon_button("worktree-switcher", Icon::ChevronDown, cx)
                            .test_support()
                            .tooltip(|_, cx| tooltip("All worktrees", cx))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                    )
                    .children(list),
            )
            // After the divider: the Run button, which never moves with
            // the pills.
            .child(strip_divider(cx))
            .children(self.run.clone())
            .child(div().flex_1())
    }

    /// One pill of the strip: the branch icon, the branch (and "main
    /// worktree" on the main one, while `label`), and what its agents do;
    /// the list row's facts in its tooltip.
    fn render_item(
        &self,
        ix: usize,
        item: StripItem,
        label: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let light = t.appearance == coqo_ui::Appearance::Light;
        let state = agent_state(&item.path, &p, cx);
        let waiting = match state_of(&item.path, cx).0 {
            Some(Badge::Waiting(n)) => Some(n),
            _ => None,
        };
        let runs = runs_of(&item.path, cx);
        let mut tip = item_tooltip(&item, waiting, state.map(|(_, what)| what), cx);
        for line in runs.iter().flat_map(|r| &r.lines) {
            tip.push('\n');
            tip.push_str(line);
        }
        let tip: SharedString = tip.into();
        let path = item.path.clone();
        let hide = hideable(&item).then(|| {
            let path = item.path.clone();
            let group: SharedString = format!("worktree-item-{ix}").into();
            div()
                .id(("worktree-item-hide", ix))
                .test_support()
                .flex_none()
                .size(px(HIDE_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .opacity(0.)
                .group_hover(group, |s| s.opacity(1.))
                .hover(|s| s.bg(p.surface_strong.hsla()))
                .child(icon(Icon::X, px(11.), p.text_muted.hsla()))
                .tooltip(|_, cx| {
                    tooltip(
                        "Hide from the strip (it stays in the list of worktrees)",
                        cx,
                    )
                })
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    HiddenWorktrees::set(&path, true, cx);
                    cx.notify();
                }))
        });
        let group: SharedString = format!("worktree-item-{ix}").into();
        strip_pill(("worktree-item", ix), item.shown, cx)
            .test_support()
            .group(group)
            .child(
                icon(
                    Icon::GitBranch,
                    px(14.),
                    if item.shown { p.sage } else { p.text_subtle }.hsla(),
                )
                .flex_none(),
            )
            .child(
                // Cut only past the cap; the label and state come on top.
                div()
                    .id(("worktree-item-branch", ix))
                    .test_support()
                    .flex_none()
                    .max_w(t.metrics.strip_pill_max)
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(item.branch),
            )
            .when(item.main && label, |d| {
                d.child(
                    div()
                        .id(("worktree-item-main", ix))
                        .test_support()
                        .flex_none()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(p.text_subtle.hsla())
                        .child(MAIN_LABEL),
                )
            })
            // What it runs: green while something runs, rose after a
            // failure.
            .children(runs.map(|runs| {
                let color = if runs.running { p.green } else { p.rose };
                div()
                    .id(("worktree-item-run", ix))
                    .test_support()
                    .flex_none()
                    .child(icon(Icon::Play, px(RUN_GLYPH), color.hsla()))
            }))
            .children(waiting.map(|n| {
                let label = if n > 9 {
                    "9+".to_owned()
                } else {
                    n.to_string()
                };
                coqo_ui::widgets::badge(label, p.sand, cx)
                    // Dark text on sand in the dark appearance, light in
                    // the light one, as the rail's badges.
                    .when(light, |b| b.text_color(p.panel_raised.hsla()))
                    .id(("worktree-item-waiting", ix))
                    .test_support()
            }))
            .children(state.filter(|_| waiting.is_none()).map(|(color, _)| {
                div()
                    .id(("worktree-item-dot", ix))
                    .test_support()
                    .flex_none()
                    .size(px(7.))
                    .rounded_full()
                    .bg(color.hsla())
            }))
            .children(hide)
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                let shown = this.current(cx).is_some_and(|w| root_of(&w) == path);
                if !shown {
                    this.select(&path, cx);
                }
            }))
            .into_any_element()
    }
}

/// What a strip item's tooltip says: what the list's row shows. The folder
/// (and "main worktree"), the branch and its changed files, what its agents
/// do, and a chat of another worktree working in it.
fn item_tooltip(item: &StripItem, waiting: Option<usize>, state: Option<&str>, cx: &App) -> String {
    let mut tip = folder_name(&item.path);
    if item.main {
        tip.push_str(" · main worktree");
    }
    tip.push('\n');
    tip.push_str(&item.branch);
    match item.changes {
        Some(1) => tip.push_str(" · 1 changed file"),
        Some(n) if n > 1 => tip.push_str(&format!(" · {n} changed files")),
        _ => {}
    }
    match (waiting, state) {
        (Some(n), _) => tip.push_str(&format!("\nAgents: {n} waiting")),
        (None, Some(what)) => tip.push_str(&format!("\nAgents: {what}")),
        (None, None) => {}
    }
    if let Some(v) =
        AgentActivity::global(cx).and_then(|a| visitor(a.read(cx).sessions(), &item.path))
    {
        tip.push('\n');
        tip.push_str(&v.label);
    }
    tip
}

impl WorktreeSwitcher {
    /// The worktrees in the order the list shows them: [`ordered`].
    pub fn ordered_worktrees(&self, cx: &App) -> Vec<Worktree> {
        let known = KnownWorkspaces::global(cx);
        ordered(
            self.worktrees(),
            |path| PinnedWorktrees::is_pinned(path, cx),
            |path| {
                known
                    .as_ref()
                    .and_then(|k| k.read(cx).on_folder(path).map(|w| w.last_opened_at))
                    .unwrap_or(0)
            },
        )
    }

    fn render_list(&self, current: &str, max_rows: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let light = t.appearance == coqo_ui::Appearance::Light;
        let rows: Vec<AnyElement> = self
            .ordered_worktrees(cx)
            .iter()
            .enumerate()
            .map(|(ix, wt)| self.render_row(ix, wt, wt.path == current, light, cx))
            .collect();
        let mut card = popup("worktree-popover", cx)
            .test_support()
            .w(px(LIST_WIDTH))
            .py(px(4.))
            .text_size(m.text_sm)
            .whitespace_normal()
            // The base dropdown hangs outside the card: a click in it is
            // not a click out of the list (it closes the dropdown itself).
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if this.form.as_ref().is_none_or(|f| f.picker.is_none()) {
                    this.close(cx)
                }
            }))
            .child(section_label("Worktrees", cx).px(px(12.)))
            .child(
                // Long lists scroll inside the card; the card never grows
                // past the window.
                div()
                    .id("worktree-rows")
                    .test_support()
                    .flex()
                    .flex_col()
                    .max_h(max_rows)
                    .overflow_y_scroll()
                    .children(rows),
            )
            .when(self.list.is_none() && self.loading, |card| {
                card.child(
                    div()
                        .px(px(12.))
                        .py(px(4.))
                        .text_color(p.text_subtle.hsla())
                        .child("Loading…"),
                )
            });
        if let Some(removal) = &self.removal {
            card = card.child(self.render_removal(removal, cx));
        }
        if let Some(error) = &self.error {
            card = card.child(
                div()
                    .id("worktree-error")
                    .test_support()
                    .mx(px(12.))
                    .my(px(4.))
                    .text_size(m.text_xs)
                    .text_color(p.rose.hsla())
                    .child(error.clone()),
            );
        }
        card = card.child(
            div()
                .h(px(1.))
                .mx(px(8.))
                .my(px(4.))
                .bg(p.border_strong.hsla()),
        );
        card = match &self.form {
            Some(form) => card.child(self.render_form(form, cx)),
            None => card.child(
                menu_item("worktree-new", cx)
                    .test_support()
                    .text_color(p.text.hsla())
                    .child(icon(Icon::Plus, px(14.), p.text.hsla()))
                    .child("New worktree…")
                    .on_click(cx.listener(|this, _, window, cx| this.start_new(window, cx))),
            ),
        };
        // Hung under the chevron that opens it, over the panels below, and
        // moved in from the window's edge when it would leave it.
        below(anchored().snap_to_window_with_margin(m.gap).child(card)).into_any_element()
    }

    fn render_row(
        &self,
        ix: usize,
        wt: &Worktree,
        current: bool,
        light: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let state = agent_state(&wt.path, &p, cx);
        // A chat of another worktree working here (a subagent's), on a
        // line of its own: "Claude working · from <chat>".
        let visiting = AgentActivity::global(cx)
            .and_then(|a| visitor(a.read(cx).sessions(), &wt.path))
            .map(|v| {
                let color = match v.state {
                    AgentState::Error => p.rose,
                    AgentState::Working => p.blue,
                    _ => p.sand,
                };
                (color, v.label)
            });
        let branch = branch_label(wt);
        let path = wt.path.clone();
        let removable = !wt.main;
        let lock = LockNote::of(wt);
        let row_wt = wt.clone();
        let text = if light { p.panel_raised } else { p.ground };
        div()
            .id(("worktree-row", ix))
            .test_support()
            .flex()
            .items_center()
            // Never squashed when the list scrolls: a row is as tall as
            // its lines (a min height would let it shrink onto them).
            .flex_none()
            .gap(px(8.))
            .mx(px(4.))
            .px(px(8.))
            .py(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .when(current, |d| d.bg(p.surface_selected.hsla()))
            .hover(|s| s.bg(p.surface_selected.hsla()))
            .on_click(cx.listener(move |this, _, _, cx| this.select(&path, cx)))
            .when(wt.main, |d| {
                d.tooltip(|_, cx| {
                    tooltip(
                        "The main worktree: the repository's own checkout. It can't be removed.",
                        cx,
                    )
                })
            })
            .child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .children(current.then(|| icon(Icon::Check, px(13.), p.sage.hsla()))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text.hsla())
                                    .child(folder_name(&wt.path)),
                            )
                            .when(wt.main, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .whitespace_nowrap()
                                        .text_size(m.text_xs)
                                        .text_color(p.text_subtle.hsla())
                                        .child("main worktree"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(icon(Icon::GitBranch, px(11.), p.text_subtle.hsla()).flex_none())
                            .child(div().min_w_0().truncate().child(branch))
                            .children(state.map(|(color, label)| {
                                div()
                                    .id(("worktree-agent", ix))
                                    .test_support()
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(div().size(px(7.)).rounded_full().bg(color.hsla()))
                                    .child(label)
                            })),
                    )
                    .children(visiting.map(|(color, label)| {
                        div()
                            .id(("worktree-visitor", ix))
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .text_size(m.text_xs)
                            .text_color(p.text_muted.hsla())
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(11.))
                                    .flex()
                                    .justify_center()
                                    .child(div().size(px(7.)).rounded_full().bg(color.hsla())),
                            )
                            .child(div().min_w_0().truncate().child(label))
                    })),
            )
            .children(wt.changes.filter(|n| *n > 0).map(|n| {
                div()
                    .id(("worktree-changes", ix))
                    .test_support()
                    .flex_none()
                    .min_w(px(18.))
                    .h(px(18.))
                    .px(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.))
                    .bg(p.sand.hsla())
                    .text_color(text.hsla())
                    .text_size(px(11.))
                    .line_height(coqo_ui::theme::Metrics::tight_line(px(11.)))
                    .font_weight(FontWeight::BOLD)
                    .child(n.to_string())
            }))
            .child({
                let pinned = PinnedWorktrees::is_pinned(&wt.path, cx);
                let pin_path = wt.path.clone();
                div()
                    .id(("worktree-pin", ix))
                    .test_support()
                    .flex_none()
                    .size(m.icon_button_sm)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.surface.hsla()))
                    .child(icon(
                        Icon::Pin,
                        px(13.),
                        if pinned { p.blue } else { p.text_subtle }.hsla(),
                    ))
                    .tooltip(move |_, cx| {
                        tooltip(if pinned { "Unpin" } else { "Pin to the top" }, cx)
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        PinnedWorktrees::toggle(&pin_path, cx);
                        cx.notify();
                    }))
            })
            .children(lock.map(|lock| {
                let tip = lock.tooltip();
                div()
                    .id(("worktree-lock", ix))
                    .test_support()
                    .flex_none()
                    .child(icon(Icon::Lock, px(13.), p.text_subtle.hsla()))
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            }))
            .children(removable.then(|| {
                coqo_ui::widgets::icon_button(("worktree-remove", ix), Icon::Trash, true, cx)
                    .test_support()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.ask_remove(&row_wt, cx);
                    }))
            }))
            .into_any_element()
    }

    fn render_removal(&self, removal: &PendingRemoval, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let dirty = removal.changes > 0;
        let lock_line = removal.locked.as_ref().map(LockNote::warning);
        let with_lock = |text: String| match &lock_line {
            Some(lock) => format!("{lock} {text}"),
            None => text,
        };
        let message: SharedString = if dirty {
            with_lock(format!(
                "{} has {} uncommitted {}. Commit or stash {} first: Coqo never forces a removal.",
                removal.name,
                removal.changes,
                if removal.changes == 1 {
                    "change"
                } else {
                    "changes"
                },
                if removal.changes == 1 { "it" } else { "them" },
            ))
        } else if removal.unpushed == 0 {
            // A locked worktree with nothing at risk: the lock is the news.
            lock_line.clone().unwrap_or_default()
        } else {
            with_lock(format!(
                "{} has {} {} no other branch has. Its branch stays, so {} kept.",
                removal.name,
                removal.unpushed,
                if removal.unpushed == 1 {
                    "commit"
                } else {
                    "commits"
                },
                if removal.unpushed == 1 {
                    "it is"
                } else {
                    "they are"
                },
            ))
        }
        .into();
        let lock = removal.locked.clone();
        // Commits only this worktree has were warned about already.
        let confirmed = removal.unpushed > 0;
        let path = removal.path.clone();
        div()
            .id("worktree-removal")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(8.))
            .mx(px(8.))
            .my(px(4.))
            .p(px(10.))
            .rounded(px(9.))
            .bg(p.ground.mix(p.sand, 0.12).hsla())
            .border_1()
            .border_color(p.sand.alpha(0.4))
            .text_size(m.text_xs)
            .text_color(p.text.hsla())
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(icon(Icon::CircleAlert, px(14.), p.sand.hsla()))
                    .child(div().flex_1().min_w_0().child(message)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.))
                    .child(
                        raised(div().px(px(10.)).py(px(4.)).rounded(px(8.)), cx)
                            .id("worktree-remove-cancel")
                            .test_support()
                            .cursor_pointer()
                            .child(if dirty { "OK" } else { "Keep it" })
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_removal(cx))),
                    )
                    .when(!dirty, |d| {
                        d.child(
                            div()
                                .id("worktree-remove-anyway")
                                .test_support()
                                .px(px(10.))
                                .py(px(4.))
                                .rounded(px(8.))
                                .cursor_pointer()
                                .bg(p.rose.hsla())
                                .text_color(p.ground.hsla())
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Remove anyway")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove_with(&path, confirmed, lock.clone(), cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The form's Base field: a dropdown button, and under it, while open,
    /// a filter and the branches it leaves.
    fn render_base(&self, form: &NewForm, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let shown = if form.base.is_empty() {
            "HEAD".to_owned()
        } else {
            form.base.clone()
        };
        let button = raised(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(m.control_height)
                .px(px(10.))
                .rounded(m.radius_control),
            cx,
        )
        .id("worktree-base")
        .test_support()
        .cursor_pointer()
        .child(icon(Icon::GitBranch, px(13.), p.text_muted.hsla()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(p.text.hsla())
                .child(shown),
        )
        .child(icon(Icon::ChevronDown, px(12.), p.text_subtle.hsla()))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, e: &MouseDownEvent, window, cx| {
                // The click that just closed the dropdown doesn't reopen it.
                if this.base_closed_by.take() == Some(e.position) {
                    return;
                }
                this.toggle_base_picker(window, cx)
            }),
        );
        let picker =
            form.picker.as_ref().map(|picker| {
                let typed = picker.filter.read(cx).text(cx).trim().to_owned();
                let branches = self.branches(cx);
                let choices = base_choices(&branches, &typed);
                let exact = choices.iter().any(|c| *c == typed);
                let row =
                    |id: ElementId, label: String, chosen: bool, base: String| {
                        div()
                            .id(id)
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .h(px(26.))
                            .px(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(chosen, |d| d.bg(p.surface_selected.hsla()))
                            .hover(|s| s.bg(p.surface_selected.hsla()))
                            .child(div().w(px(14.)).flex_none().children(
                                chosen.then(|| icon(Icon::Check, px(13.), p.sage.hsla())),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if chosen { p.text } else { p.text_muted }.hsla())
                                    .child(label),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick_base(base.clone(), window, cx)
                            }))
                    };
                let mut rows: Vec<AnyElement> = choices
                    .iter()
                    .enumerate()
                    .map(|(ix, name)| {
                        row(
                            ("worktree-base-item", ix).into(),
                            (*name).to_owned(),
                            *name == form.base,
                            (*name).to_owned(),
                        )
                        .into_any_element()
                    })
                    .collect();
                if !typed.is_empty() && !exact {
                    rows.push(
                        row(
                            "worktree-base-typed".into(),
                            format!("Use “{typed}”"),
                            false,
                            typed.clone(),
                        )
                        .into_any_element(),
                    );
                }
                // Keeps the wheel: scrolling the branches never scrolls the
                // switcher (#795).
                dropdown("worktree-base-picker", cx)
                    .test_support()
                    // A click anywhere else closes the dropdown, and only it.
                    .on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, window, cx| {
                        this.base_closed_by = Some(e.position);
                        this.close_base_picker(window, cx);
                    }))
                    .child(
                        div()
                            .px(px(4.))
                            .py(px(4.))
                            .child(field_frame(cx).w_full().child(picker.filter.clone())),
                    )
                    .child(
                        div()
                            .id("worktree-base-items")
                            .flex()
                            .flex_col()
                            .max_h(px(180.))
                            .overflow_y_scroll()
                            .children(rows),
                    )
            });
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child("Base"),
            )
            .child(div().relative().child(button).children(picker.map(below)))
            .into_any_element()
    }

    /// "Pull <base> first", a checkbox under the base (#1305); none while
    /// the base is `HEAD`.
    fn render_update_base(&self, form: &NewForm, cx: &mut Context<Self>) -> Option<AnyElement> {
        let base = form.base.trim();
        if base.is_empty() {
            return None;
        }
        let p = cx.tokens().palette.clone();
        let m = cx.tokens().metrics.clone();
        let on = form.update_base;
        let tip = format!(
            "Fetch {base}'s remote and start from its latest commit there. A base with no \
             upstream, a tag or a commit is used as it is."
        );
        Some(
            div()
                .id("worktree-update-base")
                .test_support()
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .text_size(m.text_xs)
                .text_color(p.text_muted.hsla())
                .on_click(cx.listener(|this, _, _, cx| this.toggle_update_base(cx)))
                .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                .child(
                    div()
                        .size(px(14.))
                        .flex_none()
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(on, |d| d.bg(p.sage.hsla()))
                        .when(!on, |d| d.border_1().border_color(p.border_strong.hsla()))
                        .children(on.then(|| icon(Icon::Check, px(11.), p.ground.hsla()))),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("Pull {base} first")),
                )
                .into_any_element(),
        )
    }

    fn render_form(&self, form: &NewForm, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let field = |label: &'static str, input: Entity<PromptInput>| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(label),
                )
                .child(field_frame(cx).w_full().child(input))
        };
        let dir = self
            .list
            .as_ref()
            .map(|l| format!("In {}", l.worktrees_dir));
        div()
            .id("worktree-new-form")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(12.))
            .py(px(4.))
            .child(section_label("New worktree", cx).px_0())
            .child(field("Branch", form.branch.clone()))
            .child(self.render_base(form, cx))
            .children(self.render_update_base(form, cx))
            .children(dir.map(|dir| {
                div()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .truncate()
                    .child(dir)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(div().flex_1())
                    .child(
                        button_frame(ButtonKind::Primary, false, cx)
                            .id("worktree-create")
                            .test_support()
                            .child(if self.busy { "Creating…" } else { "Create" })
                            .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod strip_tests;
