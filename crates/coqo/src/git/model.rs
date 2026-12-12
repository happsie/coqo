// SPDX-License-Identifier: Apache-2.0

//! A window's git state: each root's status, branches and stashes, kept
//! fresh from `git/changes`, and the writes the Git pane makes.
//!
//! One model per window ([`GitModel::for_window`]), shared by the Git pane,
//! the diff tabs and anything else that wants per-path status (the file
//! tree's letters, #163: [`GitModel::letter`]).
//!
//! [`GitModel::discard`] (#226) records the untracked files it moves to
//! the trash in the window's file history, so they come back with the
//! note's Undo or the file tree's.
//!
//! Fetch, pull and push (#398, ADR 0034) run one at a time per window
//! ([`GitModel::start_remote`]); what they did is the [`RemoteNotice`]
//! until dismissed or replaced. `git.auto_fetch_minutes` fetches the shown
//! root quietly on a timer.
//!
//! **Switching workspaces** (#649): a workspace's roots are kept when the
//! model shows another one or is dropped ([`workspace::keep`]), so
//! switching back in the rail shows their status, branches and stashes at
//! once, and loads them again behind. They are kept in the UI, not in
//! `coqod`: the UI already holds them, so showing them takes no round trip
//! at all, and a status shown while it is loaded again can't be taken for
//! a fresh one.

use std::collections::HashSet;
use std::time::Duration;

use coqo_protocol::methods::{
    codes,
    fs::{self, EntryKind, RestoreParams},
    git::{
        self as gm, Branch, GitChangeKind, GitChanges, PullMode, Stash, StatusEntry, StatusResult,
    },
    workspace::{RootId, WorkspaceId, WorkspaceInfo},
};
use coqo_ui::gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, Global, Subscription,
    Task, WeakEntity, Window,
};

use crate::{
    daemon::{Daemon, DaemonError, DaemonEvent},
    files::history::{FileOp, History},
    workspace::{self, Workspaces, WorkspacesEvent},
};

/// What a root's repository is, as far as the UI knows.
#[derive(Clone, Debug, PartialEq)]
pub struct RootGit {
    pub root: RootId,
    pub name: String,
    /// The last `git/status`.
    pub status: Option<StatusResult>,
    pub branches: Vec<Branch>,
    pub stashes: Vec<Stash>,
    /// Why there is no status: not a repository, git off, an error.
    pub unavailable: Option<String>,
}

impl RootGit {
    /// A root nothing is known about yet.
    pub fn new(root: RootId) -> Self {
        Self {
            root,
            name: String::new(),
            status: None,
            branches: Vec::new(),
            stashes: Vec::new(),
            unavailable: None,
        }
    }

    pub fn staged(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries().filter(|e| e.staged.is_some())
    }

    pub fn unstaged(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries()
            .filter(|e| e.unstaged.is_some() && e.conflict.is_none())
    }

    pub fn conflicts(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries().filter(|e| e.conflict.is_some())
    }

    /// How many files have changes, staged or not (the Git tab's badge).
    pub fn changed_files(&self) -> usize {
        self.entries().count()
    }

    /// What `HEAD` is, for the branch button and the status bar: the
    /// branch, `detached at <short oid>`, or `no commits`. `None` until the
    /// status is in.
    pub fn head_label(&self) -> Option<String> {
        let head = &self.status.as_ref()?.head;
        Some(head.branch.clone().unwrap_or_else(|| match &head.oid {
            Some(oid) => format!("detached at {}", &oid[..oid.len().min(7)]),
            None => "no commits".into(),
        }))
    }

    /// Whether `HEAD` is on local branch `branch`, for the branch picker.
    /// The status decides once it is in, as for the branch button: the
    /// branch list and the status load separately, so after a switch the
    /// list's `current` can still name the old branch for a while.
    pub fn is_current(&self, branch: &Branch) -> bool {
        match &self.status {
            Some(s) => !branch.remote && s.head.branch.as_deref() == Some(branch.name.as_str()),
            None => branch.current,
        }
    }

    /// `↑n ↓m` against the upstream, or `None` when level with it.
    pub fn tracking_label(&self) -> Option<String> {
        let head = &self.status.as_ref()?.head;
        let mut track = Vec::new();
        if head.ahead > 0 {
            track.push(format!("↑{}", head.ahead));
        }
        if head.behind > 0 {
            track.push(format!("↓{}", head.behind));
        }
        (!track.is_empty()).then(|| track.join(" "))
    }

    fn entries(&self) -> impl Iterator<Item = &StatusEntry> {
        self.status.iter().flat_map(|s| s.entries.iter())
    }
}

/// One part of a root's state, loaded on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Part {
    Status,
    Branches,
    Stashes,
}

/// Emitted by a [`GitModel`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitModelEvent {
    /// `git/changes` (or a write made here) changed `kinds` of `root`.
    Changed {
        root: RootId,
        kinds: Vec<GitChangeKind>,
    },
    /// A commit landed.
    Committed { root: RootId, summary: String },
    /// A fetch, pull or push finished ([`GitModel::remote_notice`] says
    /// how).
    Remote {
        root: RootId,
        op: RemoteOp,
        /// It succeeded. A run that never reached coqod is not `ok`.
        ok: bool,
        /// An automatic fetch, which sets no notice when it succeeds.
        quiet: bool,
    },
}

/// What a stash row's buttons do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StashAction {
    Apply,
    Pop,
    Drop,
}

/// A stash row's click made while a write was running: it runs when the
/// write ends.
#[derive(Clone, Debug)]
struct QueuedStash {
    workspace: WorkspaceId,
    root: RootId,
    index: u32,
    oid: String,
    action: StashAction,
}

/// What the last discard did, for the pane's note (with Undo when it moved
/// untracked files to the trash).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscardNotice {
    pub root: RootId,
    /// "Discarded the changes to “a.rs”", "Moved “new.txt” to the trash".
    pub text: String,
    /// The trash moves, as recorded in the window's file history: undo
    /// restores them.
    pub ops: Vec<FileOp>,
}

/// The note's text for a discard of `tracked` files and `trashed` ones.
pub fn discard_text(tracked: &[String], trashed: &[String]) -> String {
    let name = |p: &str| {
        p.trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or(p)
            .to_owned()
    };
    let files = |n: usize| if n == 1 { "file" } else { "files" };
    match (tracked, trashed) {
        ([one], []) => format!("Discarded the changes to “{}”", name(one)),
        (t, []) => format!("Discarded the changes to {} {}", t.len(), files(t.len())),
        ([], [one]) => format!("Moved “{}” to the trash", name(one)),
        ([], t) => format!("Moved {} untracked files to the trash", t.len()),
        (t, u) => format!(
            "Discarded the changes to {} {} and moved {} untracked {} to the trash",
            t.len(),
            files(t.len()),
            u.len(),
            files(u.len())
        ),
    }
}

/// The file history's record of `path` (root-relative) moved to the trash:
/// `restore` brings it back, else `no_restore` says why it can't.
fn trash_op(
    root: RootId,
    path: String,
    kind: EntryKind,
    restore: Option<String>,
    no_restore: Option<String>,
) -> FileOp {
    let name = path.rsplit('/').next().unwrap_or(&path);
    let why = format!("“{name}” can't be restored.");
    FileOp::Delete {
        root,
        restore: restore.ok_or_else(|| no_restore.unwrap_or(why)),
        path,
        kind,
    }
}

/// A network operation on a root's repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteOp {
    Fetch,
    Pull,
    Push,
}

impl RemoteOp {
    /// While it runs: "Fetching…", "Pulling…", "Pushing…".
    pub fn running(self) -> &'static str {
        match self {
            RemoteOp::Fetch => "Fetching…",
            RemoteOp::Pull => "Pulling…",
            RemoteOp::Push => "Pushing…",
        }
    }
}

/// The operation running now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteRun {
    pub root: RootId,
    pub op: RemoteOp,
    /// An auto-fetch: no notice unless it fails in a new way.
    pub quiet: bool,
}

/// A one-off follow-up a failed operation offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Diverged: pull once with rebase.
    PullRebase,
    /// Diverged: pull once with a merge.
    PullMerge,
    /// Push rejected: pull first.
    Pull,
}

impl Offer {
    pub fn label(self) -> &'static str {
        match self {
            Offer::PullRebase => "Pull with rebase",
            Offer::PullMerge => "Pull with merge",
            Offer::Pull => "Pull",
        }
    }
}

/// What the last fetch, pull or push did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteNotice {
    pub root: RootId,
    /// "Pulled 21 commits", "Pushed main to origin", or why it failed.
    pub text: String,
    pub failed: bool,
    pub offers: Vec<Offer>,
}

/// A workspace's git state, kept for when a model shows it again (#649).
#[derive(Clone)]
struct KeptGit {
    roots: Vec<RootGit>,
    selected: Option<RootId>,
}

/// The status the pane shows: an untracked folder is one row (#457).
fn status_params(p: gm::RepoParams) -> gm::StatusParams {
    gm::StatusParams {
        workspace: p.workspace,
        root: p.root,
        collapse_untracked: true,
    }
}

/// "Pulled n commits" or "Already up to date".
pub fn pulled_text(commits: u32) -> String {
    match commits {
        0 => "Already up to date".into(),
        1 => "Pulled 1 commit".into(),
        n => format!("Pulled {n} commits"),
    }
}

/// What a push did, in words.
pub fn pushed_text(r: &gm::PushResult) -> String {
    if r.up_to_date {
        format!("{} already has everything on {}", r.remote, r.branch)
    } else if r.set_upstream {
        format!(
            "Pushed {b} to {r}, and {b} now tracks {r}/{b}",
            b = r.branch,
            r = r.remote
        )
    } else {
        format!("Pushed {} to {}", r.branch, r.remote)
    }
}

/// What a fetch found, from the status after it.
pub fn fetched_text(remotes: &[String], head: Option<&gm::Head>) -> String {
    let from = match remotes {
        [one] => one.clone(),
        _ => "every remote".into(),
    };
    match head {
        Some(h) if h.behind > 0 => format!(
            "Fetched {from}: {} has {} new {}",
            h.upstream.as_deref().unwrap_or("the upstream"),
            h.behind,
            if h.behind == 1 { "commit" } else { "commits" }
        ),
        _ => format!("Fetched {from}: nothing new"),
    }
}

/// The git state of one window's workspace.
pub struct GitModel {
    workspace: Option<WorkspaceInfo>,
    roots: Vec<RootGit>,
    /// The root the Git pane shows, picked with its chips; `None` follows
    /// the first repository.
    selected: Option<RootId>,
    in_flight: HashSet<(RootId, Part)>,
    stale: HashSet<(RootId, Part)>,
    /// The last write that failed, for the pane to show.
    error: Option<String>,
    /// What the last discard did.
    notice: Option<DiscardNotice>,
    /// The window's file history: trash moves of a discard go in it, so
    /// the file tree's undo brings them back too (#291).
    history: Option<Entity<History>>,
    /// Writes in flight.
    busy: usize,
    /// A stash click waiting for the writes in flight to end.
    queued_stash: Option<QueuedStash>,
    /// The fetch, pull or push running now.
    remote: Option<RemoteRun>,
    /// What the last one did.
    remote_notice: Option<RemoteNotice>,
    /// The last auto-fetch failure, shown once.
    auto_fetch_error: Option<String>,
    /// `git.auto_fetch_minutes` the timer runs on (0: none).
    auto_fetch_minutes: u64,
    _auto_fetch: Option<Task<()>>,
    _changes: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for GitModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitModel")
            .field("workspace", &self.workspace.as_ref().map(|w| &w.id))
            .field("roots", &self.roots.len())
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<GitModelEvent> for GitModel {}

/// The models, by window.
#[derive(Default)]
struct GitModels(Vec<(AnyWindowHandle, WeakEntity<GitModel>)>);

impl Global for GitModels {}

impl GitModel {
    /// `window`'s model, made on first use. The views that hold it keep it
    /// alive.
    pub fn for_window(window: &mut Window, cx: &mut App) -> Entity<GitModel> {
        let handle = window.window_handle();
        let models = cx.default_global::<GitModels>();
        models.0.retain(|(_, m)| m.upgrade().is_some());
        if let Some(model) = models
            .0
            .iter()
            .find(|(h, _)| *h == handle)
            .and_then(|(_, m)| m.upgrade())
        {
            return model;
        }
        let workspaces = Workspaces::for_window(window, cx);
        let history = History::for_window(window, cx);
        let model = cx.new(|cx| GitModel::new(workspaces, Some(history), cx));
        cx.default_global::<GitModels>()
            .0
            .push((handle, model.downgrade()));
        model
    }

    fn new(
        workspaces: Option<Entity<Workspaces>>,
        history: Option<Entity<History>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(workspaces) = &workspaces {
            subscriptions.push(cx.subscribe(workspaces, |this, workspaces, event, cx| {
                if *event == WorkspacesEvent::CurrentChanged {
                    let info = workspaces.read(cx).current().cloned();
                    this.set_workspace(info, cx);
                }
            }));
        }
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(cx.subscribe(&daemon, |this, _, event, cx| match event {
                DaemonEvent::Connected => {
                    let info = this.workspace.clone();
                    this.set_workspace(info, cx);
                }
                DaemonEvent::Disconnected => {
                    this.in_flight.clear();
                    this.stale.clear();
                    this.busy = 0;
                    this.queued_stash = None;
                    this.remote = None;
                    cx.notify();
                }
            }));
        }
        // Dropped with the views that held it (a window switching
        // workspaces builds its panes again): keep what it showed.
        subscriptions.push(cx.on_release(|this, cx| this.keep_shown(cx)));
        subscriptions.push(
            cx.observe_global::<crate::settings::Settings>(|this, cx| this.arm_auto_fetch(cx)),
        );
        let current = workspaces
            .as_ref()
            .and_then(|w| w.read(cx).current().cloned());
        let mut this = Self {
            workspace: None,
            roots: Vec::new(),
            selected: None,
            in_flight: HashSet::new(),
            stale: HashSet::new(),
            error: None,
            notice: None,
            history,
            busy: 0,
            queued_stash: None,
            remote: None,
            remote_notice: None,
            auto_fetch_error: None,
            auto_fetch_minutes: 0,
            _auto_fetch: None,
            _changes: None,
            _subscriptions: subscriptions,
        };
        this.set_workspace(current, cx);
        this.arm_auto_fetch(cx);
        this
    }

    pub fn workspace(&self) -> Option<&WorkspaceInfo> {
        self.workspace.as_ref()
    }

    /// Every root of the workspace, in display order.
    pub fn roots(&self) -> &[RootGit] {
        &self.roots
    }

    pub fn root(&self, root: RootId) -> Option<&RootGit> {
        self.roots.iter().find(|r| r.root == root)
    }

    /// The root the Git pane shows, and the sidebar badge and status bar
    /// describe: the selected one, else the first repository, else the
    /// first root.
    pub fn shown_root(&self) -> Option<RootId> {
        self.selected
            .filter(|s| self.roots.iter().any(|r| r.root == *s))
            .or_else(|| {
                self.roots
                    .iter()
                    .find(|r| r.status.is_some())
                    .map(|r| r.root)
            })
            .or_else(|| self.roots.first().map(|r| r.root))
    }

    /// Show `root` (the pane's root chips).
    pub fn select_root(&mut self, root: RootId, cx: &mut Context<Self>) {
        self.selected = Some(root);
        cx.notify();
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
    }

    /// Show `message` in the pane's error banner (a failure the pane saw
    /// itself, not one of the model's writes).
    pub fn set_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message);
        cx.notify();
    }

    /// Whether a write is in flight.
    pub fn is_busy(&self) -> bool {
        self.busy > 0
    }

    /// Whether `root`'s status is still loading for the first time.
    pub fn is_loading(&self, root: RootId) -> bool {
        self.root(root)
            .is_some_and(|r| r.status.is_none() && r.unavailable.is_none())
    }

    /// Whether a `git/status` is in flight, also behind one already shown
    /// (a workspace switched back to). For measurements.
    #[cfg(test)]
    pub fn is_loading_status(&self) -> bool {
        self.in_flight.iter().any(|(_, part)| *part == Part::Status)
    }

    /// Read `root`'s branches again, with no change event before it.
    #[cfg(test)]
    pub fn load_branches_for_tests(&mut self, root: RootId, cx: &mut Context<Self>) {
        self.load(root, Part::Branches, cx);
    }

    /// Whether a `git/branches` is in flight.
    #[cfg(test)]
    pub fn is_loading_branches(&self) -> bool {
        self.in_flight
            .iter()
            .any(|(_, part)| *part == Part::Branches)
    }

    /// `root`'s folder in its repository ([`super::paths`]): `""` at the
    /// top, or while its status is unknown.
    pub fn repo_prefix(&self, root: RootId) -> &str {
        self.root(root)
            .and_then(|r| r.status.as_ref())
            .map_or("", |s| s.repo.prefix.as_str())
    }

    /// The status letter of `path` (root-relative, `/`-separated) for a
    /// file tree: `M`, `A`, `D`, `T`, `?` or `U` (see
    /// [`StatusEntry::letter`]). `None` when unchanged or unknown.
    #[cfg(test)]
    pub fn letter(&self, root: RootId, path: &str) -> Option<char> {
        let status = self.root(root)?.status.as_ref()?;
        let git_path = super::paths::repo_path(&status.repo.prefix, path);
        status
            .entries
            .iter()
            .find(|e| e.path == git_path || e.path.strip_suffix('/') == Some(&git_path))
            .and_then(StatusEntry::letter)
    }

    /// Show `info` (or nothing): subscribe to its `git/changes` and load
    /// every root. The same workspace again (a reconnect), or one shown
    /// before (a switch back, #649), shows what it showed until the new
    /// state lands.
    fn set_workspace(&mut self, info: Option<WorkspaceInfo>, cx: &mut Context<Self>) {
        let same = self.workspace.as_ref().map(|w| &w.id) == info.as_ref().map(|w| &w.id);
        if !same {
            self.keep_shown(cx);
            match info
                .as_ref()
                .and_then(|w| workspace::kept::<KeptGit>(&w.id, cx))
            {
                Some(kept) => {
                    self.roots = kept.roots;
                    self.selected = kept.selected;
                }
                None => {
                    self.roots.clear();
                    self.selected = None;
                }
            }
            self.error = None;
            self.notice = None;
            self.remote_notice = None;
            self.auto_fetch_error = None;
        }
        self.in_flight.clear();
        self.stale.clear();
        self._changes = None;
        self.workspace = info;
        let Some(info) = self.workspace.clone() else {
            cx.notify();
            return;
        };
        let previous = std::mem::take(&mut self.roots);
        self.roots = info
            .roots
            .iter()
            .map(|r| {
                let mut root = previous
                    .iter()
                    .find(|p| p.root == r.id)
                    .cloned()
                    .unwrap_or_else(|| RootGit::new(r.id));
                root.name.clone_from(&r.name);
                root
            })
            .collect();
        self.subscribe(info.id.clone(), cx);
        self.reload(cx);
        cx.notify();
    }

    /// Keep the roots of the workspace shown, to show when it is shown
    /// again.
    fn keep_shown(&mut self, cx: &mut App) {
        let Some(workspace) = self.workspace.as_ref().map(|w| w.id.clone()) else {
            return;
        };
        let state = KeptGit {
            roots: std::mem::take(&mut self.roots),
            selected: self.selected.take(),
        };
        crate::workspace::keep(workspace, state, cx);
    }

    /// Load every part of every root.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let roots: Vec<RootId> = self.roots.iter().map(|r| r.root).collect();
        for root in roots {
            for part in [Part::Status, Part::Branches, Part::Stashes] {
                self.load(root, part, cx);
            }
        }
    }

    fn subscribe(&mut self, workspace: WorkspaceId, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let changes = daemon
            .read(cx)
            .subscribe::<gm::Changes>(gm::ChangesParams { workspace });
        self._changes = Some(cx.spawn(async move |this, cx| {
            let Ok(mut stream) = changes.await else {
                return;
            };
            // The first loads raced the subscription: a change made before
            // the daemon's watch was up is in no event. Now that every
            // later change is, treat everything as changed once, so the
            // model and whatever follows it (the diff tabs) catch up.
            if this
                .update(cx, |this, cx| this.everything_changed(cx))
                .is_err()
            {
                return;
            }
            while let Some(Ok(changes)) = stream.next().await {
                if this
                    .update(cx, |this, cx| this.changed(changes, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn everything_changed(&mut self, cx: &mut Context<Self>) {
        use GitChangeKind as K;
        let roots: Vec<RootId> = self.roots.iter().map(|r| r.root).collect();
        for root in roots {
            let kinds = vec![
                K::Worktree,
                K::Index,
                K::Head,
                K::Refs,
                K::Stash,
                K::Worktrees,
            ];
            self.changed(GitChanges { root, kinds }, cx);
        }
    }

    fn changed(&mut self, changes: GitChanges, cx: &mut Context<Self>) {
        use GitChangeKind as K;
        let has = |k: K| changes.kinds.contains(&k);
        if has(K::Worktree) || has(K::Index) || has(K::Head) {
            self.load(changes.root, Part::Status, cx);
        }
        if has(K::Refs) || has(K::Head) {
            super::blame::CommitCache::invalidate(changes.root, cx);
            self.load(changes.root, Part::Branches, cx);
        }
        if has(K::Stash) {
            self.load(changes.root, Part::Stashes, cx);
        }
        cx.emit(GitModelEvent::Changed {
            root: changes.root,
            kinds: changes.kinds,
        });
    }

    fn params(&self, root: RootId) -> Option<gm::RepoParams> {
        Some(gm::RepoParams {
            workspace: self.workspace.as_ref()?.id.clone(),
            root,
        })
    }

    fn load(&mut self, root: RootId, part: Part, cx: &mut Context<Self>) {
        let (Some(params), Some(daemon)) = (self.params(root), Daemon::global(cx)) else {
            return;
        };
        if !self.in_flight.insert((root, part)) {
            self.stale.insert((root, part));
            return;
        }
        let workspace = params.workspace.clone();
        let daemon = daemon.read(cx);
        let task = match part {
            Part::Status => {
                let call = daemon.request::<gm::Status>(status_params(params));
                cx.spawn(async move |this, cx| {
                    let result = call.await;
                    this.update(cx, |this, cx| {
                        if let Some(r) = this.loaded(&workspace, root, part, cx) {
                            match result {
                                Ok(status) => {
                                    r.status = Some(status);
                                    r.unavailable = None;
                                }
                                Err(DaemonError::NotConnected) => {}
                                Err(err) => {
                                    r.status = None;
                                    r.unavailable = Some(unavailable(&err));
                                }
                            }
                        }
                    })
                    .ok();
                })
            }
            Part::Branches => {
                let call = daemon.request::<gm::Branches>(params);
                cx.spawn(async move |this, cx| {
                    let result = call.await;
                    this.update(cx, |this, cx| {
                        if let (Some(r), Ok(b)) = (this.loaded(&workspace, root, part, cx), result)
                        {
                            r.branches = b.branches;
                            // A commit's refs are never older than the
                            // branches shown: details kept from before this
                            // answer may predate it. Not every load follows
                            // a `refs` event (a stale load, a reload, a
                            // write), and an event can come after the
                            // answer (#1238).
                            super::blame::CommitCache::invalidate(root, cx);
                        }
                    })
                    .ok();
                })
            }
            Part::Stashes => {
                let call = daemon.request::<gm::StashList>(params);
                cx.spawn(async move |this, cx| {
                    let result = call.await;
                    this.update(cx, |this, cx| {
                        if let (Some(r), Ok(s)) = (this.loaded(&workspace, root, part, cx), result)
                        {
                            r.stashes = s.stashes;
                        }
                    })
                    .ok();
                })
            }
        };
        task.detach();
    }

    /// A load of `part` landed: the root to store it in, if it's still
    /// shown. Loads it again if it went stale in flight.
    fn loaded(
        &mut self,
        workspace: &WorkspaceId,
        root: RootId,
        part: Part,
        cx: &mut Context<Self>,
    ) -> Option<&mut RootGit> {
        if self.workspace.as_ref().map(|w| &w.id) != Some(workspace) {
            return None;
        }
        self.in_flight.remove(&(root, part));
        if self.stale.remove(&(root, part)) {
            self.load(root, part, cx);
        }
        cx.notify();
        self.roots.iter_mut().find(|r| r.root == root)
    }

    // ---- writes ------------------------------------------------------------

    /// Run a write; on success reload `parts` of `root` and call `done`.
    fn write<M: coqo_protocol::Method>(
        &mut self,
        root: RootId,
        params: M::Params,
        parts: &'static [Part],
        done: impl FnOnce(&mut Self, M::Result, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon.read(cx).request::<M>(params);
        self.busy += 1;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.busy = this.busy.saturating_sub(1);
                match result {
                    Ok(value) => {
                        this.error = None;
                        for part in parts {
                            this.load(root, *part, cx);
                        }
                        done(this, value, cx);
                    }
                    Err(err) => {
                        this.error = Some(err.to_string());
                        // The write may have changed (or refused to change)
                        // what the lists show: look again.
                        for part in parts {
                            this.load(root, *part, cx);
                        }
                    }
                }
                this.run_queued_stash(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn stage_params(&self, root: RootId, paths: Vec<String>) -> Option<gm::StageParams> {
        Some(gm::StageParams {
            workspace: self.workspace.as_ref()?.id.clone(),
            root,
            paths,
            lines: None,
        })
    }

    /// Stage whole files (`git add -A`).
    pub fn stage(&mut self, root: RootId, paths: Vec<String>, cx: &mut Context<Self>) {
        if let Some(p) = self.stage_params(root, paths) {
            self.write::<gm::Stage>(root, p, &[Part::Status], |_, (), _| {}, cx);
        }
    }

    /// Unstage whole files.
    pub fn unstage(&mut self, root: RootId, paths: Vec<String>, cx: &mut Context<Self>) {
        if let Some(p) = self.stage_params(root, paths) {
            self.write::<gm::Unstage>(root, p, &[Part::Status], |_, (), _| {}, cx);
        }
    }

    /// Discard the unstaged changes of whole files (`git/discard`): tracked
    /// ones go back to their index version, untracked ones to the trash.
    /// The trash moves go in the window's file history, so they can be
    /// undone ([`undo_discard`](Self::undo_discard), or undo in the file
    /// tree). The pane asks first.
    pub fn discard(&mut self, root: RootId, paths: Vec<String>, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.as_ref().map(|w| w.id.clone()) else {
            return;
        };
        if paths.is_empty() {
            return;
        }
        self.notice = None;
        let params = gm::DiscardParams {
            workspace,
            root,
            paths: paths.clone(),
            lines: None,
        };
        self.write::<gm::Discard>(
            root,
            params,
            &[Part::Status],
            move |this, result, cx| {
                let trashed: Vec<String> = result.trashed.iter().map(|t| t.path.clone()).collect();
                let tracked: Vec<String> = paths
                    .iter()
                    .filter(|p| !trashed.contains(p))
                    .cloned()
                    .collect();
                let ops: Vec<FileOp> = result
                    .trashed
                    .into_iter()
                    .map(|t| trash_op(root, t.root_path, EntryKind::File, t.restore, t.no_restore))
                    .collect();
                this.trashed(root, discard_text(&tracked, &trashed), ops, cx);
            },
            cx,
        );
    }

    /// Move the untracked folder `path` (as the status names it, `out/`)
    /// to the trash (`fs/delete`), as [`discard`](Self::discard) does an
    /// untracked file: in the window's file history, with the same note
    /// and Undo. The pane asks first.
    pub fn trash_folder(&mut self, root: RootId, path: String, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.as_ref().map(|w| w.id.clone()) else {
            return;
        };
        self.notice = None;
        // `fs/delete` takes a root path; git's start at the work tree's
        // top, which may be above the root.
        let folder = path.trim_end_matches('/');
        let in_root = super::paths::root_path(self.repo_prefix(root), folder)
            .unwrap_or_else(|| folder.to_owned());
        let params = fs::DeleteParams {
            workspace,
            root,
            path: in_root.clone(),
            permanent: false,
        };
        self.write::<fs::Delete>(
            root,
            params,
            &[Part::Status],
            move |this, result, cx| {
                let op = trash_op(
                    root,
                    in_root,
                    EntryKind::Dir,
                    result.restore,
                    result.no_restore,
                );
                this.trashed(root, discard_text(&[], &[path]), vec![op], cx);
            },
            cx,
        );
    }

    /// Record what a discard moved to the trash in the window's file
    /// history, and say so in the note.
    fn trashed(&mut self, root: RootId, text: String, ops: Vec<FileOp>, cx: &mut Context<Self>) {
        if let Some(history) = &self.history {
            history.update(cx, |h, _| {
                for op in &ops {
                    h.record(op.clone());
                }
            });
        }
        self.notice = Some(DiscardNotice { root, text, ops });
    }

    /// What the last discard did, until dismissed.
    pub fn notice(&self) -> Option<&DiscardNotice> {
        self.notice.as_ref()
    }

    pub fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
    }

    /// Whether the last discard's trash moves can be undone: they are still
    /// the newest operations in the window's file history.
    pub fn can_undo_discard(&self, cx: &App) -> bool {
        match (&self.notice, &self.history) {
            (Some(n), Some(h)) => {
                n.ops.iter().all(|op| op.cannot_undo().is_none()) && h.read(cx).ends_with(&n.ops)
            }
            _ => false,
        }
    }

    /// Bring back what the last discard moved to the trash (`fs/restore`),
    /// taking it off the file history as an undo there would.
    pub fn undo_discard(&mut self, cx: &mut Context<Self>) {
        if !self.can_undo_discard(cx) {
            return;
        }
        let (Some(notice), Some(history), Some(daemon), Some(workspace)) = (
            self.notice.take(),
            self.history.clone(),
            Daemon::global(cx),
            self.workspace.as_ref().map(|w| w.id.clone()),
        ) else {
            return;
        };
        let ops = history.update(cx, |h, _| {
            let mut taken: Vec<FileOp> = (0..notice.ops.len())
                .filter_map(|_| h.take_undo())
                .collect();
            taken.reverse();
            taken
        });
        let calls: Vec<_> = ops
            .iter()
            .filter_map(|op| match op {
                FileOp::Delete {
                    root,
                    path,
                    restore: Ok(token),
                    ..
                } => Some(daemon.read(cx).request::<fs::Restore>(RestoreParams {
                    workspace: workspace.clone(),
                    root: *root,
                    path: path.clone(),
                    restore: token.clone(),
                })),
                _ => None,
            })
            .collect();
        self.busy += 1;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut results = Vec::new();
            for call in calls {
                results.push(call.await);
            }
            this.update(cx, |this, cx| {
                this.busy = this.busy.saturating_sub(1);
                let mut failed = None;
                history.update(cx, |h, _| {
                    for (op, result) in ops.into_iter().zip(results) {
                        match result {
                            Ok(_) => h.undone(op),
                            Err(err) => {
                                failed.get_or_insert(err.to_string());
                                h.put_back(op, true);
                            }
                        }
                    }
                });
                if let Some(err) = failed {
                    this.error = Some(format!("Couldn't restore from the trash: {err}"));
                }
                this.load(notice.root, Part::Status, cx);
                this.run_queued_stash(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Commit what's staged.
    pub fn commit(&mut self, root: RootId, message: String, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.as_ref().map(|w| w.id.clone()) else {
            return;
        };
        let params = gm::CommitParams {
            workspace,
            root,
            message,
            amend: false,
        };
        self.write::<gm::Commit>(
            root,
            params,
            &[Part::Status, Part::Branches],
            move |_, result, cx| {
                cx.emit(GitModelEvent::Committed {
                    root,
                    summary: result.summary,
                });
            },
            cx,
        );
    }

    pub fn switch_branch(&mut self, root: RootId, name: String, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.as_ref().map(|w| w.id.clone()) else {
            return;
        };
        let params = gm::SwitchBranchParams {
            workspace,
            root,
            name,
        };
        self.write::<gm::SwitchBranch>(
            root,
            params,
            &[Part::Status, Part::Branches],
            |_, (), _| {},
            cx,
        );
    }

    /// Create branch `name` at `HEAD` and switch to it.
    pub fn create_branch(&mut self, root: RootId, name: String, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.as_ref().map(|w| w.id.clone()) else {
            return;
        };
        let params = gm::CreateBranchParams {
            workspace,
            root,
            name,
            start: None,
            switch: true,
        };
        self.write::<gm::CreateBranch>(
            root,
            params,
            &[Part::Status, Part::Branches],
            |_, (), _| {},
            cx,
        );
    }

    /// Stash the work tree and the index, untracked files included.
    pub fn stash_push(&mut self, root: RootId, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.as_ref().map(|w| w.id.clone()) else {
            return;
        };
        let params = gm::StashPushParams {
            workspace,
            root,
            message: None,
            include_untracked: true,
        };
        self.write::<gm::StashPush>(
            root,
            params,
            &[Part::Status, Part::Stashes],
            |this, result, cx| {
                if !result.created {
                    this.error = Some("No local changes to stash".into());
                    cx.notify();
                }
            },
            cx,
        );
    }

    /// Apply, pop or drop `stash@{index}`, which must still be `oid` (the
    /// list shifts when a stash goes, so a row's index alone can name
    /// another stash).
    ///
    /// While a write is running the click waits for it to end (one click;
    /// more are ignored), so two git writes never race on the repository.
    /// It is not dropped: `git/changes` can show a write's result, a new
    /// stash row, before the write itself has answered, and a click on
    /// that row must still act (#1080). If the write moved the stash, the
    /// oid check refuses the click and the pane says so.
    pub fn stash(
        &mut self,
        root: RootId,
        index: u32,
        oid: String,
        action: StashAction,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.as_ref().map(|w| w.id.clone()) else {
            return;
        };
        let click = QueuedStash {
            workspace,
            root,
            index,
            oid,
            action,
        };
        if self.is_busy() {
            self.queued_stash.get_or_insert(click);
            return;
        }
        self.run_stash(click, cx);
    }

    /// Run the stash click that waited, once no write is in flight, if
    /// the workspace it was made in is still shown.
    fn run_queued_stash(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let Some(click) = self.queued_stash.take() else {
            return;
        };
        if self.workspace.as_ref().map(|w| &w.id) == Some(&click.workspace) {
            self.run_stash(click, cx);
        }
    }

    fn run_stash(&mut self, click: QueuedStash, cx: &mut Context<Self>) {
        let QueuedStash {
            workspace,
            root,
            index,
            oid,
            action,
        } = click;
        let params = gm::StashParams {
            workspace,
            root,
            index,
            oid: Some(oid),
        };
        let parts = &[Part::Status, Part::Stashes];
        match action {
            StashAction::Apply => {
                self.write::<gm::StashApply>(root, params, parts, |_, (), _| {}, cx);
            }
            StashAction::Pop => self.write::<gm::StashPop>(root, params, parts, |_, (), _| {}, cx),
            StashAction::Drop => {
                self.write::<gm::StashDrop>(root, params, parts, |_, (), _| {}, cx);
            }
        }
    }

    // ---- fetch, pull, push (#398) --------------------------------------------

    /// The fetch, pull or push running now.
    pub fn remote_run(&self) -> Option<RemoteRun> {
        self.remote
    }

    /// What the last fetch, pull or push did, until dismissed.
    pub fn remote_notice(&self) -> Option<&RemoteNotice> {
        self.remote_notice.as_ref()
    }

    pub fn dismiss_remote_notice(&mut self, cx: &mut Context<Self>) {
        self.remote_notice = None;
        cx.notify();
    }

    /// `git.pull_mode` in this workspace.
    fn pull_mode(&self, cx: &App) -> PullMode {
        let workspace = self.workspace.as_ref().map(|w| &w.id);
        crate::settings::get(cx)
            .value(crate::settings::PULL_MODE, workspace)
            .as_ref()
            .and_then(|v| v.as_str())
            .and_then(PullMode::from_setting)
            .unwrap_or_default()
    }

    /// Fetch, pull or push `root`'s repository, unless one runs already.
    /// A pull without `mode` uses `git.pull_mode`.
    pub fn start_remote(
        &mut self,
        root: RootId,
        op: RemoteOp,
        mode: Option<PullMode>,
        cx: &mut Context<Self>,
    ) {
        self.run_remote(root, op, mode, false, cx);
    }

    fn run_remote(
        &mut self,
        root: RootId,
        op: RemoteOp,
        mode: Option<PullMode>,
        quiet: bool,
        cx: &mut Context<Self>,
    ) {
        if self.remote.is_some() {
            return;
        }
        let (Some(params), Some(daemon)) = (self.params(root), Daemon::global(cx)) else {
            return;
        };
        let workspace = params.workspace.clone();
        let mode = mode.unwrap_or_else(|| self.pull_mode(cx));
        let d = daemon.read(cx);
        /// What a call brings back: a fetch's remotes, or the notice's text.
        enum Done {
            Fetched(Vec<String>),
            Text(String),
        }
        let call: futures_util::future::BoxFuture<'static, Result<Done, DaemonError>> = match op {
            RemoteOp::Fetch => {
                let call = d.request::<gm::Fetch>(gm::FetchParams {
                    workspace: params.workspace.clone(),
                    root,
                    all: false,
                });
                Box::pin(async move { call.await.map(|r| Done::Fetched(r.remotes)) })
            }
            RemoteOp::Pull => {
                let call = d.request::<gm::Pull>(gm::PullParams {
                    workspace: params.workspace.clone(),
                    root,
                    mode: Some(mode),
                });
                Box::pin(async move { call.await.map(|r| Done::Text(pulled_text(r.commits))) })
            }
            RemoteOp::Push => {
                let call = d.request::<gm::Push>(params.clone());
                Box::pin(async move { call.await.map(|r| Done::Text(pushed_text(&r))) })
            }
        };
        self.remote = Some(RemoteRun { root, op, quiet });
        if !quiet {
            self.remote_notice = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match call.await {
                // What's new, from the status after it.
                Ok(Done::Fetched(remotes)) => {
                    let status = this
                        .update(cx, |_, cx| {
                            Daemon::global(cx)
                                .map(|d| d.read(cx).request::<gm::Status>(status_params(params)))
                        })
                        .ok()
                        .flatten();
                    let head = match status {
                        Some(call) => call.await.ok().map(|s| s.head),
                        None => None,
                    };
                    Ok(fetched_text(&remotes, head.as_ref()))
                }
                Ok(Done::Text(text)) => Ok(text),
                Err(err) => Err(err),
            };
            this.update(cx, |this, cx| {
                if this.workspace.as_ref().map(|w| &w.id) != Some(&workspace) {
                    this.remote = None;
                    return;
                }
                this.remote = None;
                let ok = result.is_ok();
                for part in [Part::Status, Part::Branches] {
                    this.load(root, part, cx);
                }
                match result {
                    Ok(text) if !quiet => {
                        this.remote_notice = Some(RemoteNotice {
                            root,
                            text,
                            failed: false,
                            offers: Vec::new(),
                        });
                    }
                    Ok(_) => this.auto_fetch_error = None,
                    Err(DaemonError::NotConnected) => {}
                    Err(err) => {
                        let text = err.to_string();
                        if quiet && this.auto_fetch_error.as_deref() == Some(text.as_str()) {
                            return;
                        }
                        if quiet {
                            this.auto_fetch_error = Some(text.clone());
                        }
                        let offers = match err.code() {
                            Some(codes::GIT_DIVERGED) => vec![Offer::PullRebase, Offer::PullMerge],
                            Some(codes::GIT_PUSH_REJECTED) => vec![Offer::Pull],
                            _ => Vec::new(),
                        };
                        this.remote_notice = Some(RemoteNotice {
                            root,
                            text,
                            failed: true,
                            offers,
                        });
                    }
                }
                cx.emit(GitModelEvent::Remote {
                    root,
                    op,
                    ok,
                    quiet,
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Run what a notice offers.
    pub fn take_offer(&mut self, offer: Offer, cx: &mut Context<Self>) {
        let Some(root) = self.remote_notice.as_ref().map(|n| n.root) else {
            return;
        };
        let mode = match offer {
            Offer::PullRebase => Some(PullMode::Rebase),
            Offer::PullMerge => Some(PullMode::Merge),
            Offer::Pull => None,
        };
        self.start_remote(root, RemoteOp::Pull, mode, cx);
    }

    /// Follow `git.auto_fetch_minutes`: (re)start the timer when it
    /// changed.
    fn arm_auto_fetch(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.as_ref().map(|w| &w.id);
        let minutes = crate::settings::get(cx)
            .value(crate::settings::AUTO_FETCH_MINUTES, workspace)
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .min(24 * 60);
        if minutes == self.auto_fetch_minutes {
            return;
        }
        self.auto_fetch_minutes = minutes;
        self._auto_fetch = (minutes > 0).then(|| {
            let every = Duration::from_secs(minutes * 60);
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(every).await;
                    if this.update(cx, |this, cx| this.auto_fetch(cx)).is_err() {
                        break;
                    }
                }
            })
        });
    }

    /// One auto-fetch tick: the shown root, if it tracks an upstream and
    /// nothing else runs.
    fn auto_fetch(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.shown_root() else {
            return;
        };
        let tracks = self
            .root(root)
            .and_then(|r| r.status.as_ref())
            .is_some_and(|s| s.head.upstream.is_some());
        if tracks {
            self.run_remote(root, RemoteOp::Fetch, None, true, cx);
        }
    }

    /// Show `notice` as the last network operation's (screenshots).
    #[cfg(test)]
    pub fn set_remote_notice_for_tests(&mut self, notice: RemoteNotice, cx: &mut Context<Self>) {
        self.remote_notice = Some(notice);
        cx.notify();
    }

    /// Show `run` as running (screenshots).
    #[cfg(test)]
    pub fn set_remote_run_for_tests(&mut self, run: Option<RemoteRun>, cx: &mut Context<Self>) {
        self.remote = run;
        cx.notify();
    }

    /// Show `roots` without a daemon (screenshots, tests).
    #[cfg(test)]
    pub fn set_for_tests(
        &mut self,
        workspace: WorkspaceInfo,
        roots: Vec<RootGit>,
        cx: &mut Context<Self>,
    ) {
        self._changes = None;
        self.workspace = Some(workspace);
        self.roots = roots;
        cx.notify();
    }

    /// Show `notice` as the last discard's (screenshots).
    #[cfg(test)]
    pub fn set_notice_for_tests(&mut self, notice: DiscardNotice, cx: &mut Context<Self>) {
        self.notice = Some(notice);
        cx.notify();
    }
}

/// Why a root has no status, in words.
fn unavailable(err: &DaemonError) -> String {
    match err.code() {
        Some(codes::NOT_A_REPOSITORY) => "Not a git repository".into(),
        _ => err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::discard_text;

    #[test]
    fn discard_notes() {
        let s = |v: &[&str]| v.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            discard_text(&s(&["src/a.rs"]), &[]),
            "Discarded the changes to “a.rs”"
        );
        assert_eq!(
            discard_text(&s(&["a", "b"]), &[]),
            "Discarded the changes to 2 files"
        );
        assert_eq!(
            discard_text(&[], &s(&["n/new.txt"])),
            "Moved “new.txt” to the trash"
        );
        assert_eq!(
            discard_text(&s(&["a"]), &s(&["b", "c"])),
            "Discarded the changes to 1 file and moved 2 untracked files to the trash"
        );
    }
}
