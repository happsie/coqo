// SPDX-License-Identifier: Apache-2.0

//! The PR inbox (design board 5, PLAN §7.8, issue #105). See
//! `docs/design/pr-inbox.md`.
//!
//! - [`Inbox`] (one per app) follows the daemon's inbox (#104): `inbox/get`
//!   and the `inbox/changes` topic, each change the whole snapshot. It is
//!   **account-wide**: every change request the user is involved in, on
//!   every signed-in code-host account, cloned or not. It tells the daemon
//!   while an inbox tab is on screen (`inbox/focus`), so it polls faster,
//!   marks a row read when it is opened (`inbox/markRead`), and clones a
//!   repository (`git/clone`).
//! - The **inbox tab** ([`view::InboxTab`], kind [`KIND`]) lists the
//!   sections with their counts in a virtualised list, the accounts and
//!   their states, and the filters. The rail's inbox button opens it, with
//!   the review-requested count as its badge.
//! - Nothing here knows GitHub: rows carry provider-neutral fields, and the
//!   filters a host cannot answer are hidden by its capabilities.

pub mod view;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use coqo_protocol::methods::git::{CloneParams, CloneRepo};
use coqo_protocol::methods::inbox;
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::dock::register_tab_kind;
use coqo_ui::gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EventEmitter, Global, Subscription,
    Task, WeakEntity,
};

use crate::daemon::{Daemon, DaemonEvent};
use crate::workspace::Workspaces;
use coqo_protocol::methods::inbox::{
    ChangeRef, ChecksState, Focus, FocusParams, InboxAccount, InboxRow, InboxSnapshot, MarkRead,
    MarkReadParams, RefreshParams, RepoRef, ReviewDecision, SectionKey,
};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

/// The inbox tab's kind. Persisted: never change it.
pub const KIND: &str = "inbox";

coqo_ui::gpui::actions!(
    inbox,
    [
        /// Show the PR inbox (open it, or bring its tab forward).
        ShowInbox,
    ]
);

/// Register the tab kind and the command, and create the app's [`Inbox`].
/// Call after [`daemon::init`](crate::daemon::init), if there is a daemon.
pub fn init(cx: &mut App) {
    crate::commands::register(
        cx,
        [crate::commands::Command::new(
            "inbox.show",
            "Show pull requests",
            "Pull requests",
            ShowInbox,
        )],
    );
    register_tab_kind(cx, KIND, |_, window, cx| Some(view::new(window, cx)));
    let inbox = cx.new(Inbox::new);
    cx.set_global(GlobalInbox(inbox));
}

struct GlobalInbox(Entity<Inbox>);

impl Global for GlobalInbox {}

/// What the inbox asks its tabs to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxEvent {
    /// Bring this row into view and select it (an alert pointed at it).
    Reveal(ChangeRef),
}

/// A clone in progress, or how it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cloning {
    /// `git/clone` runs.
    Running,
    /// It failed: why, as the daemon said (never a URL).
    Failed(String),
}

/// The daemon's inbox, kept current. See the module docs.
pub struct Inbox {
    snapshot: Option<InboxSnapshot>,
    /// Why the inbox couldn't be read.
    error: Option<String>,
    /// A refresh the user asked for runs.
    refreshing: bool,
    /// Windows that show an inbox tab.
    shown: HashSet<AnyWindowHandle>,
    /// What `inbox/focus` last said.
    focused: bool,
    clones: HashMap<ChangeRef, Cloning>,
    _follow: Option<Task<()>>,
    _refresh: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for Inbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inbox")
            .field("rows", &self.snapshot.as_ref().map(row_count))
            .field("error", &self.error)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<InboxEvent> for Inbox {}

fn row_count(s: &InboxSnapshot) -> usize {
    s.sections.iter().map(|s| s.rows.len()).sum()
}

impl Inbox {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let daemon = Daemon::global(cx);
        if let Some(daemon) = &daemon {
            subscriptions.push(cx.subscribe(daemon, |this, _, event, cx| match event {
                DaemonEvent::Connected => {
                    this.follow(cx);
                    // A new connection: the daemon forgot the focus.
                    this.focused = false;
                    this.send_focus(cx);
                }
                DaemonEvent::Disconnected => this._follow = None,
            }));
        }
        let mut this = Self {
            snapshot: None,
            error: None,
            refreshing: false,
            shown: HashSet::new(),
            focused: false,
            clones: HashMap::new(),
            _follow: None,
            _refresh: None,
            _subscriptions: subscriptions,
        };
        if daemon.is_some_and(|d| d.read(cx).is_connected()) {
            this.follow(cx);
        }
        this
    }

    /// The app's inbox, once [`init`] ran.
    pub fn global(cx: &App) -> Option<Entity<Inbox>> {
        cx.try_global::<GlobalInbox>().map(|g| g.0.clone())
    }

    fn daemon(cx: &App) -> Option<Entity<Daemon>> {
        Daemon::global(cx).filter(|d| d.read(cx).is_connected())
    }

    /// Subscribe to `inbox/changes`, then read the snapshot: a change that
    /// comes meanwhile is newer, and is applied after it.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let changes = daemon.read(cx).subscribe::<inbox::Changes>(());
        self._follow = Some(cx.spawn(async move |this, cx| {
            let stream = changes.await;
            let Ok(Some(get)) = this.update(cx, |_, cx| {
                Self::daemon(cx).map(|d| d.read(cx).request::<inbox::Get>(()))
            }) else {
                return;
            };
            let first = get.await;
            let ok = this.update(cx, |this, cx| match first {
                Ok(snapshot) => this.set(snapshot, cx),
                Err(err) => {
                    eprintln!("coqo: couldn't read the inbox: {err}");
                    this.error = Some(err.to_string());
                    cx.notify();
                }
            });
            let (Ok(()), Ok(mut stream)) = (ok, stream) else {
                return;
            };
            while let Some(item) = stream.next().await {
                let applied = this.update(cx, |this, cx| match item {
                    Ok(changed) => this.set(changed.snapshot, cx),
                    Err(err) => eprintln!("coqo: the inbox feed failed: {err}"),
                });
                if applied.is_err() {
                    return;
                }
            }
        }));
    }

    fn set(&mut self, snapshot: InboxSnapshot, cx: &mut Context<Self>) {
        // A clone that worked shows as a project now: forget it.
        self.clones.retain(|id, state| {
            *state != Cloning::Running
                || !snapshot
                    .sections
                    .iter()
                    .flat_map(|s| &s.rows)
                    .any(|r| &r.id == id && r.local.is_some())
        });
        self.snapshot = Some(snapshot);
        self.error = None;
        cx.notify();
    }

    /// Replace the snapshot, for tests and screenshots without a daemon.
    #[cfg(test)]
    pub fn set_for_tests(&mut self, snapshot: InboxSnapshot, cx: &mut Context<Self>) {
        self.set(snapshot, cx);
    }

    /// The inbox as last read, if it was.
    pub fn snapshot(&self) -> Option<&InboxSnapshot> {
        self.snapshot.as_ref()
    }

    /// Why the inbox couldn't be read.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether a refresh the user asked for runs.
    pub fn is_refreshing(&self) -> bool {
        self.refreshing
    }

    /// How many change requests ask for the user's review: the rail's
    /// badge.
    pub fn review_requested(&self) -> usize {
        self.snapshot
            .as_ref()
            .and_then(|s| {
                s.sections
                    .iter()
                    .find(|s| s.key == SectionKey::ReviewRequested)
            })
            .map_or(0, |s| s.rows.len())
    }

    /// One row, by id.
    pub fn row(&self, id: &ChangeRef) -> Option<&InboxRow> {
        self.snapshot
            .as_ref()?
            .sections
            .iter()
            .flat_map(|s| &s.rows)
            .find(|r| &r.id == id)
    }

    /// Whether `inbox/focus` last said the inbox is on screen.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// Window `window` shows an inbox tab (`shown`), or no longer does. The
    /// daemon hears `inbox/focus` when the first one shows and when the
    /// last one hides.
    pub fn set_shown(&mut self, window: AnyWindowHandle, shown: bool, cx: &mut Context<Self>) {
        let changed = if shown {
            self.shown.insert(window)
        } else {
            self.shown.remove(&window)
        };
        if changed {
            self.send_focus(cx);
        }
    }

    fn send_focus(&mut self, cx: &mut Context<Self>) {
        let focused = !self.shown.is_empty();
        if focused == self.focused {
            return;
        }
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        self.focused = focused;
        let sent = daemon.read(cx).request::<Focus>(FocusParams { focused });
        cx.background_spawn(async move {
            if let Err(err) = sent.await {
                eprintln!("coqo: couldn't tell the inbox it is on screen: {err}");
            }
        })
        .detach();
    }

    /// The user opened `id`: its unread dot goes now, and in the daemon.
    pub fn mark_read(&mut self, id: &ChangeRef, cx: &mut Context<Self>) {
        let mut was_unread = false;
        if let Some(snapshot) = &mut self.snapshot {
            for row in snapshot
                .sections
                .iter_mut()
                .flat_map(|s| s.rows.iter_mut())
                .filter(|r| &r.id == id)
            {
                was_unread |= row.unread;
                row.unread = false;
            }
        }
        if was_unread {
            cx.notify();
        }
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let sent = daemon
            .read(cx)
            .request::<MarkRead>(MarkReadParams { id: id.clone() });
        cx.background_spawn(async move {
            if let Err(err) = sent.await {
                eprintln!("coqo: couldn't mark the pull request read: {err}");
            }
        })
        .detach();
    }

    /// Poll now: `account`'s host, or every one.
    pub fn refresh(&mut self, account: Option<&AccountKey>, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let params = RefreshParams {
            provider: account.map(|a| a.provider.clone()),
            host: account.map(|a| a.host.clone()),
        };
        let refreshed = daemon.read(cx).request::<inbox::Refresh>(params);
        self.refreshing = true;
        cx.notify();
        self._refresh = Some(cx.spawn(async move |this, cx| {
            let result = refreshed.await;
            this.update(cx, |this, cx| {
                this.refreshing = false;
                match result {
                    Ok(snapshot) => this.set(snapshot, cx),
                    Err(err) => {
                        eprintln!("coqo: couldn't refresh the inbox: {err}");
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    /// Ask the tabs to bring `id` into view (an alert pointed at it).
    pub fn reveal(&mut self, id: ChangeRef, cx: &mut Context<Self>) {
        cx.emit(InboxEvent::Reveal(id));
    }

    /// The clone of `id`'s repository, while it runs or after it failed.
    pub fn cloning(&self, id: &ChangeRef) -> Option<&Cloning> {
        self.clones.get(id)
    }

    /// Clone `row`'s repository into `parent/<name>` with the user's own
    /// git (`git/clone`), then open it as a project in `workspaces`' window.
    pub fn clone_into(
        &mut self,
        row: &InboxRow,
        parent: PathBuf,
        workspaces: WeakEntity<Workspaces>,
        cx: &mut Context<Self>,
    ) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let urls = &row.clone_urls;
        let (url, ssh_url) = match (&urls.https, &urls.ssh) {
            (Some(https), ssh) => (https.clone(), ssh.clone()),
            (None, Some(ssh)) => (ssh.clone(), None),
            (None, None) => {
                self.clones.insert(
                    row.id.clone(),
                    Cloning::Failed("The host gave no URL to clone it from.".into()),
                );
                cx.notify();
                return;
            }
        };
        let dest = parent.join(&row.repo.name);
        let params = CloneParams {
            url,
            ssh_url,
            dest: dest.to_string_lossy().into_owned(),
            name: Some(row.repo.to_string()),
        };
        let cloned = daemon.read(cx).request::<CloneRepo>(params);
        let id = row.id.clone();
        self.clones.insert(id.clone(), Cloning::Running);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cloned.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(done) => {
                        let path = done.path;
                        let opened = workspaces
                            .update(cx, |w, cx| w.open_path(PathBuf::from(&path), cx))
                            .is_ok();
                        if opened {
                            // Done: the row follows the snapshot from here,
                            // not a state that waits for it.
                            this.clones.remove(&id);
                        } else {
                            this.clones.insert(
                                id,
                                Cloning::Failed(format!(
                                    "Cloned to {path}, but the window to open it in is gone."
                                )),
                            );
                        }
                    }
                    Err(err) => {
                        this.clones.insert(id, Cloning::Failed(err.to_string()));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

// ---- what the list shows ------------------------------------------------------------

/// One code-host account: a provider and a host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AccountKey {
    pub provider: String,
    pub host: String,
}

impl AccountKey {
    pub fn of(account: &InboxAccount) -> Self {
        Self {
            provider: account.provider.clone(),
            host: account.host.clone(),
        }
    }

    /// Whether `repo` is on this account's host.
    pub fn holds(&self, repo: &RepoRef) -> bool {
        repo.provider == self.provider && repo.host == self.host
    }
}

/// Drafts, ready ones, or both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Readiness {
    #[default]
    All,
    /// Not drafts.
    Ready,
    /// Only drafts.
    Drafts,
}

/// The filters over the list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    /// Words that must all appear in the repository, number, title or
    /// author, in any case.
    pub text: String,
    /// Only this repository.
    pub repo: Option<RepoRef>,
    pub readiness: Readiness,
    /// Only those whose checks fail.
    pub ci_failing: bool,
    /// Only those waiting on the user ([`waiting_on_me`]).
    pub waiting_on_me: bool,
    /// Only this account's (with several accounts).
    pub account: Option<AccountKey>,
}

impl Filters {
    /// Whether any filter narrows the list.
    pub fn is_active(&self) -> bool {
        let none = Self {
            account: self.account.clone(),
            ..Self::default()
        };
        self.text.trim() != "" || *self != none
    }

    /// Whether `row` passes.
    pub fn matches(&self, row: &InboxRow) -> bool {
        if self.account.as_ref().is_some_and(|a| !a.holds(&row.repo))
            || self.repo.as_ref().is_some_and(|r| r != &row.repo)
            || (self.readiness == Readiness::Ready && row.draft)
            || (self.readiness == Readiness::Drafts && !row.draft)
            || (self.ci_failing && row.checks.state != ChecksState::Failing)
            || (self.waiting_on_me && !waiting_on_me(row))
        {
            return false;
        }
        let haystack = format!(
            "{}/{} #{} {} {}",
            row.repo.owner,
            row.repo.name,
            row.number,
            row.title,
            row.author.as_deref().unwrap_or_default()
        )
        .to_lowercase();
        self.text
            .split_whitespace()
            .all(|word| haystack.contains(&word.to_lowercase()))
    }
}

/// Whether the next step on `row` is the user's: their review is asked
/// for, or it is theirs and changes were requested or its checks fail.
pub fn waiting_on_me(row: &InboxRow) -> bool {
    row.sections.contains(&SectionKey::ReviewRequested)
        || (row.sections.contains(&SectionKey::Authored)
            && (row.review_decision == Some(ReviewDecision::ChangesRequested)
                || row.checks.state == ChecksState::Failing))
}

/// A section as listed: its rows that pass the filters and are not listed
/// in an earlier section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed<'a> {
    pub key: SectionKey,
    pub rows: Vec<&'a InboxRow>,
    /// The hosts have more than were fetched.
    pub more: bool,
}

/// The sections in board 5's order, each row once (in the first of its
/// sections), filtered. Sections with nothing to show are left out.
pub fn listed<'a>(snapshot: &'a InboxSnapshot, filters: &Filters) -> Vec<Listed<'a>> {
    let mut seen: HashSet<&ChangeRef> = HashSet::new();
    let mut out = Vec::new();
    for key in SectionKey::ALL {
        let Some(section) = snapshot.sections.iter().find(|s| s.key == key) else {
            continue;
        };
        let rows: Vec<&InboxRow> = section
            .rows
            .iter()
            .filter(|r| seen.insert(&r.id))
            .filter(|r| filters.matches(r))
            .collect();
        if !rows.is_empty() {
            out.push(Listed {
                key,
                rows,
                more: section.total > section.rows.len() as u64,
            });
        }
    }
    out
}

/// A section's label, as board 5 writes it (in capitals there).
pub fn section_label(key: SectionKey) -> &'static str {
    match key {
        SectionKey::ReviewRequested => "Review requested",
        SectionKey::Assigned => "Assigned",
        SectionKey::Authored => "Yours",
        SectionKey::Mentioned => "Mentioned",
    }
}

/// The repositories of the rows, sorted, each once: the repository filter's
/// choices.
pub fn repos(snapshot: &InboxSnapshot) -> Vec<(RepoRef, usize)> {
    let mut counts: HashMap<&RepoRef, HashSet<&ChangeRef>> = HashMap::new();
    for row in snapshot.sections.iter().flat_map(|s| &s.rows) {
        counts.entry(&row.repo).or_default().insert(&row.id);
    }
    let mut list: Vec<(RepoRef, usize)> = counts
        .into_iter()
        .map(|(r, ids)| (r.clone(), ids.len()))
        .collect();
    list.sort_by(|a, b| {
        (&a.0.owner, &a.0.name, &a.0.host).cmp(&(&b.0.owner, &b.0.name, &b.0.host))
    });
    list
}

/// What a row offers for local work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalAction {
    /// A worktree is on the PR's branch: open it (its workspace, or the
    /// folder when it isn't one yet).
    OpenWorktree {
        workspace: Option<WorkspaceId>,
        path: String,
    },
    /// The repository is a project: open it.
    OpenProject { workspace: WorkspaceId },
    /// Not cloned: clone it into a folder the user picks.
    Clone,
}

impl LocalAction {
    /// What `row` offers.
    pub fn of(row: &InboxRow) -> Self {
        let local = row.local.as_ref();
        if let Some(wt) = local.and_then(|l| l.worktree.as_ref()) {
            return Self::OpenWorktree {
                workspace: wt.workspace.clone(),
                path: wt.path.clone(),
            };
        }
        match local.and_then(|l| l.projects.first()) {
            Some(p) => Self::OpenProject {
                workspace: p.workspace.clone(),
            },
            None => Self::Clone,
        }
    }

    /// The button's label.
    pub fn label(&self, row: &InboxRow) -> String {
        match self {
            Self::OpenWorktree { .. } => "Open worktree".into(),
            Self::OpenProject { .. } => "Open project".into(),
            Self::Clone => format!("Clone {}…", row.repo),
        }
    }
}
