// SPDX-License-Identifier: Apache-2.0

//! `inbox/*`: the PR Inbox's poller, store and alerts (PLAN §7.8, issue
//! #104, ADR 0039).
//!
//! - **Accounts.** The inbox covers every code-host account auth knows
//!   ([`TokenSource::hosts`], Settings → Code hosts). A signed-in one is
//!   polled through its [`GitHost`] in the daemon's registry
//!   (`DaemonContext::git_hosts`); a signed-out one is listed as
//!   `signed_out` and not polled. A sign-in change (`codehosts/*`) updates
//!   the accounts at once.
//! - **Polling.** Each account is polled every `inbox.poll_interval_s`
//!   (default 60 s), a third of that while the inbox is on screen
//!   (`inbox/focus`), five times that once the daemon has stopped its idle
//!   services. A poll is **one** `search_changes` call with every section
//!   (one GraphQL request on GitHub), plus one per further page of a long
//!   section, then one `change_details` call for the rows whose
//!   `updated_at` or head commit changed (20 per request). Before polling,
//!   the host's [`RateLimitState`] is read: in a backoff, or with less
//!   left than two polls (or a twentieth of the quota, for the PR view),
//!   the account waits until the reset. A `RateLimited` answer waits until
//!   its `reset_at`; a server or network error backs off, doubling up to
//!   15 minutes. The implementation never sleeps: [`InboxService::poll_due`]
//!   polls what is due and says when to come back, and the loop waits.
//! - **Store.** Each account's last snapshot is a row of `inbox_accounts`
//!   in `coqo.db` ([`store`]): its rows, deduplicated by change request,
//!   each with its sections and the details fetched for it. `inbox/get`
//!   serves it at once after a restart.
//! - **Unread.** A row is unread when it changed after the user last opened
//!   it (`inbox/markRead`, kept in `inbox_read`). An account's first sync
//!   marks everything read: the user knew those already.
//! - **Local code** ([`local`]): each row says which workspaces have a
//!   clone of its repository (by normalised remote) and which worktree is
//!   on its head branch. Rebuilt when workspaces change and on every poll.
//! - **Alerts** ([`notify`]): review requested, CI failing, approved or
//!   changes requested, new comments and reviews; only for changes after an
//!   account's first sync.
//!
//! **Access:** every route takes the daemon token.

pub(crate) mod local;
pub mod notify;
pub(crate) mod store;

#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use coqo_githost::registry::HostRegistry;
use coqo_githost::{
    ChangeFilter, ChangeQuery, ChangeRequest, ChangeSearch, CheckState, GitHost, GitHostError,
    HostInfo, ProviderKind, RateLimitState, Reviewer, TokenSource,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::inbox::{
    self as im, AccountState, ChecksState, ChecksSummary, FocusParams, HostCapabilities,
    InboxAccount, InboxChanged, InboxRow, InboxSection, InboxSnapshot, MarkReadParams,
    RefreshParams, SectionKey,
};
use coqo_protocol::methods::pr_worktree::LocalState;
use coqo_protocol::methods::workspace::{EventsParams, WorkspaceEvent};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, SeqLog};
use futures_util::StreamExt as _;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use self::local::LocalIndex;
use self::notify::Action;
use self::store::{Store, StoreError};
use crate::alerts::AlertService;
use crate::workspace::WorkspaceService;

/// `inbox.poll_interval_s`: seconds between polls of each account.
pub const POLL_INTERVAL: &str = "inbox.poll_interval_s";
/// Its default.
pub const DEFAULT_INTERVAL_S: u64 = 60;
/// Its bounds.
pub const MIN_INTERVAL_S: u64 = 15;
/// Its bounds.
pub const MAX_INTERVAL_S: u64 = 3600;
/// The longest backoff after errors that pass.
const MAX_BACKOFF_MS: i64 = 15 * 60 * 1000;
/// The shortest wait of the loop, so nothing can make it spin.
const MIN_WAIT_MS: i64 = 1000;
/// Rows kept per section and account (pages of [`ChangeSearch::DEFAULT_PAGE`]).
pub const MAX_ROWS: usize = 300;
/// Change events kept for slow subscribers.
const CHANGE_LOG: usize = 16;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn storage_error(e: &StoreError) -> ErrorObject {
    ErrorObject::new(codes::STORAGE_ERROR, format!("inbox store: {e}"))
}

// ---- time and pace ------------------------------------------------------------

/// Wall-clock time, Unix milliseconds: hosts give their resets in it.
pub trait Clock: Send + Sync + fmt::Debug {
    /// Now.
    fn now_ms(&self) -> i64;
}

/// The system clock.
#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        coqo_storage::Timestamp::now().0
    }
}

/// What the poll interval depends on, read before each poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
    /// `inbox.poll_interval_s`.
    pub interval_s: u64,
    /// A client is attached (`inbox/focus` counts only then).
    pub attached: bool,
    /// The daemon stopped its idle services: poll less.
    pub idle: bool,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            interval_s: DEFAULT_INTERVAL_S,
            attached: true,
            idle: false,
        }
    }
}

/// Reads the [`Pace`].
pub type PaceSource = Arc<dyn Fn() -> Pace + Send + Sync>;

/// Opens the [`GitHost`] of a signed-in account.
pub type Opener = Arc<
    dyn Fn(&HostInfo, Arc<dyn TokenSource>) -> coqo_githost::Result<Arc<dyn GitHost>> + Send + Sync,
>;

/// The hosts of `registry` (the daemon's, kept in step with sign-ins),
/// opening one the registry has not caught up with yet.
pub fn registry_opener(registry: Arc<HostRegistry>) -> Opener {
    let agent = format!("coqo/{}", crate::daemon::VERSION);
    Arc::new(move |info, tokens| {
        if let Some(kind) = ProviderKind::parse(&info.provider)
            && let Some(host) = registry.get(kind, &info.host)
        {
            return Ok(host);
        }
        let host = coqo_githost::registry::open(info, tokens, &agent)?;
        registry.insert(Arc::clone(&host));
        Ok(host)
    })
}

// ---- the stored snapshot -------------------------------------------------------

/// A change request in an account's snapshot, once however many sections
/// list it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StoredRow {
    /// As the list returned it.
    pub change: ChangeRequest,
    /// The sections it is in.
    pub sections: Vec<SectionKey>,
    /// Its head branch, from its details.
    #[serde(default)]
    pub head_ref: Option<String>,
    /// Its head repository, for one from a fork.
    #[serde(default)]
    pub head_repo: Option<coqo_githost::RepoRef>,
    /// The `(updated_at, head_sha)` its details were fetched at.
    #[serde(default)]
    pub details_of: Option<(i64, String)>,
}

impl StoredRow {
    fn details_current(&self) -> bool {
        self.details_of
            .as_ref()
            .is_some_and(|(at, sha)| *at == self.change.updated_at && *sha == self.change.head_sha)
    }
}

/// An account's last successful poll.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AccountSnapshot {
    /// The user's login.
    #[serde(default)]
    pub user: Option<String>,
    /// When, Unix milliseconds.
    pub refreshed_at: i64,
    /// Each section's size, as the host counts it.
    #[serde(default)]
    pub totals: BTreeMap<SectionKey, u64>,
    /// The rows, newest update first.
    pub rows: Vec<StoredRow>,
}

/// `provider:host/owner/name#number`, the key of a change request's read
/// mark and alerts.
pub(crate) fn change_key(c: &coqo_githost::ChangeRef) -> String {
    format!(
        "{}:{}/{}/{}#{}",
        c.repo.provider.as_str(),
        c.repo.host.to_ascii_lowercase(),
        c.repo.owner,
        c.repo.name,
        c.number
    )
}

fn protocol_key(c: &im::ChangeRef) -> String {
    format!(
        "{}:{}/{}/{}#{}",
        c.repo.provider,
        c.repo.host.to_ascii_lowercase(),
        c.repo.owner,
        c.repo.name,
        c.number
    )
}

fn protocol_repo(r: &coqo_githost::RepoRef) -> im::RepoRef {
    im::RepoRef {
        provider: r.provider.as_str().to_owned(),
        host: r.host.clone(),
        owner: r.owner.clone(),
        name: r.name.clone(),
    }
}

pub(crate) fn protocol_change_ref(c: &coqo_githost::ChangeRef) -> im::ChangeRef {
    im::ChangeRef {
        repo: protocol_repo(&c.repo),
        number: c.number,
    }
}

fn filter_of(key: SectionKey) -> ChangeFilter {
    match key {
        SectionKey::ReviewRequested => ChangeFilter::ReviewRequested,
        SectionKey::Assigned => ChangeFilter::Assigned,
        SectionKey::Authored => ChangeFilter::Authored,
        SectionKey::Mentioned => ChangeFilter::Mentioned,
    }
}

pub(crate) fn capabilities(c: coqo_githost::Capabilities) -> HostCapabilities {
    HostCapabilities {
        pending_reviews: c.pending_reviews,
        review_verdicts: c.review_verdicts,
        request_changes: c.request_changes,
        resolvable_threads: c.resolvable_threads,
        multi_line_threads: c.multi_line_threads,
        file_threads: c.file_threads,
        suggestions: c.suggestions,
        edit_comments: c.edit_comments,
        delete_comments: c.delete_comments,
        checks: c.checks,
        drafts: c.drafts,
        batched_search: c.batched_search,
    }
}

fn row_of(
    r: &StoredRow,
    read_at: Option<i64>,
    local: &LocalIndex,
    managed: Option<&Managed>,
) -> InboxRow {
    let c = &r.change;
    let mut local = local.find(&c.id.repo, r.head_repo.as_ref(), r.head_ref.as_deref());
    // The worktree Coqo made for it (#108) is the row's worktree, whatever
    // its branch is called.
    if let Some(m) = managed {
        local.get_or_insert_with(im::LocalMatch::default).worktree = Some(im::LocalWorktree {
            workspace: Some(m.workspace.clone()),
            path: m.path.clone(),
            branch: m.branch.clone(),
            state: Some(m.state.clone()),
        });
    }
    let counts = c.check_counts.unwrap_or_default();
    InboxRow {
        id: protocol_change_ref(&c.id),
        repo: protocol_repo(&c.id.repo),
        number: c.id.number,
        title: c.title.clone(),
        url: c.url.clone(),
        author: c.author.as_ref().map(|a| a.login.clone()),
        draft: c.draft,
        state: match c.state {
            coqo_githost::ChangeState::Open => im::ChangeState::Open,
            coqo_githost::ChangeState::Closed => im::ChangeState::Closed,
            coqo_githost::ChangeState::Merged => im::ChangeState::Merged,
        },
        updated_at: c.updated_at,
        additions: c.additions,
        deletions: c.deletions,
        checks: ChecksSummary {
            state: match c.checks {
                None => ChecksState::None,
                Some(CheckState::Success) => ChecksState::Passing,
                Some(CheckState::Failure | CheckState::Error) => ChecksState::Failing,
                Some(CheckState::Pending | CheckState::Expected) => ChecksState::Pending,
            },
            failing: counts.failing,
            total: counts.total,
        },
        review_decision: c.review_decision.map(|d| match d {
            coqo_githost::ReviewDecision::Approved => im::ReviewDecision::Approved,
            coqo_githost::ReviewDecision::ChangesRequested => im::ReviewDecision::ChangesRequested,
            coqo_githost::ReviewDecision::ReviewRequired => im::ReviewDecision::ReviewRequired,
        }),
        review_requests: c
            .review_requests
            .iter()
            .map(|r| match r {
                Reviewer::User { login } => im::ReviewRequest::User {
                    login: login.clone(),
                },
                Reviewer::Team { org, slug } => im::ReviewRequest::Team {
                    org: org.clone(),
                    slug: slug.clone(),
                },
            })
            .collect(),
        sections: r.sections.clone(),
        re_review: c.needs_re_review() && r.sections.contains(&SectionKey::ReviewRequested),
        unread: read_at.is_none_or(|at| c.updated_at > at),
        head_ref: r.head_ref.clone(),
        clone_urls: im::CloneUrls {
            https: c.clone_urls.https.clone(),
            ssh: c.clone_urls.ssh.clone(),
        },
        local,
    }
}

// ---- the service ----------------------------------------------------------------

type Key = (String, String);

fn key_of(provider: &str, host: &str) -> Key {
    (provider.to_owned(), host.to_ascii_lowercase())
}

#[derive(Debug)]
struct Account {
    provider: String,
    host_name: String,
    info: Option<HostInfo>,
    host: Option<Arc<dyn GitHost>>,
    state: AccountState,
    snapshot: Option<AccountSnapshot>,
    /// When the last poll started, Unix milliseconds.
    last_attempt: Option<i64>,
    /// No poll before then (a rate limit, a backoff).
    hold_until: Option<i64>,
    /// Errors that pass, in a row.
    failures: u32,
    /// `viewer()` was asked (once).
    viewer_asked: bool,
}

impl Account {
    fn new(provider: &str, host: &str) -> Self {
        Self {
            provider: provider.to_owned(),
            host_name: host.to_owned(),
            info: None,
            host: None,
            state: AccountState::Ok,
            snapshot: None,
            last_attempt: None,
            hold_until: None,
            failures: 0,
            viewer_asked: false,
        }
    }

    fn user(&self) -> Option<String> {
        self.info
            .as_ref()
            .and_then(|i| i.user.clone())
            .or_else(|| self.snapshot.as_ref().and_then(|s| s.user.clone()))
    }

    fn due_at(&self, interval: i64) -> i64 {
        let regular = self.last_attempt.map_or(i64::MIN, |at| at + interval);
        regular.max(self.hold_until.unwrap_or(i64::MIN))
    }
}

#[derive(Debug)]
struct Inner {
    store: Store,
    accounts: BTreeMap<Key, Account>,
    read: HashMap<String, i64>,
    local: LocalIndex,
    /// The worktrees Coqo made for change requests (#108), by change key.
    managed: HashMap<String, Managed>,
    focused: bool,
    published: Option<InboxSnapshot>,
}

/// The worktree Coqo made for a change request, as the inbox shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Managed {
    pub workspace: coqo_protocol::methods::workspace::WorkspaceId,
    pub path: String,
    pub branch: String,
    pub state: LocalState,
}

/// What the PR worktrees (#108) need to know of a change request.
#[derive(Clone, Debug)]
pub(crate) struct ChangeInfo {
    pub title: String,
    /// The head commit as last polled.
    pub head_sha: String,
    pub head_repo: Option<coqo_githost::RepoRef>,
    /// It is in the inbox's open list.
    pub open: bool,
}

/// The daemon's PR Inbox. See the module docs.
pub struct InboxService {
    inner: Mutex<Inner>,
    /// One poll at a time.
    polling: tokio::sync::Mutex<()>,
    tokens: Arc<dyn TokenSource>,
    opener: Opener,
    registry: Arc<HostRegistry>,
    alerts: Option<Arc<AlertService>>,
    workspaces: Option<Arc<WorkspaceService>>,
    pace: PaceSource,
    clock: Arc<dyn Clock>,
    changes: Arc<SeqLog<InboxChanged>>,
    wake: Notify,
    /// Counts finished poll rounds, for the PR worktrees' upkeep (#108).
    polled: tokio::sync::watch::Sender<u64>,
}

impl fmt::Debug for InboxService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InboxService").finish_non_exhaustive()
    }
}

/// What [`InboxService::open`] is built from.
pub struct InboxConfig {
    /// The code-host accounts.
    pub tokens: Arc<dyn TokenSource>,
    /// Opens a signed-in account's host.
    pub opener: Opener,
    /// Where the open hosts are kept.
    pub registry: Arc<HostRegistry>,
    /// Where alerts go.
    pub alerts: Option<Arc<AlertService>>,
    /// The workspaces, for the local mapping.
    pub workspaces: Option<Arc<WorkspaceService>>,
    /// The poll interval and the daemon's state.
    pub pace: PaceSource,
    /// Wall-clock time.
    pub clock: Arc<dyn Clock>,
}

impl fmt::Debug for InboxConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InboxConfig").finish_non_exhaustive()
    }
}

impl InboxService {
    /// The service over the global database at `db`, with the stored
    /// snapshots loaded. Nothing is polled until [`Self::poll_due`] (or
    /// [`Self::spawn`]).
    pub fn open(db: &Path, config: InboxConfig) -> Result<Arc<Self>, StoreError> {
        let store = Store::open(db)?;
        let read = store.read()?;
        let mut accounts = BTreeMap::new();
        for ((provider, host), snapshot) in store.accounts()? {
            let mut account = Account::new(&provider, &host);
            account.snapshot = Some(snapshot);
            accounts.insert(key_of(&provider, &host), account);
        }
        Ok(Arc::new(Self {
            inner: Mutex::new(Inner {
                store,
                accounts,
                read,
                local: LocalIndex::default(),
                managed: HashMap::new(),
                focused: false,
                published: None,
            }),
            polled: tokio::sync::watch::channel(0).0,
            polling: tokio::sync::Mutex::new(()),
            tokens: config.tokens,
            opener: config.opener,
            registry: config.registry,
            alerts: config.alerts,
            workspaces: config.workspaces,
            pace: config.pace,
            clock: config.clock,
            changes: Arc::new(SeqLog::new(CHANGE_LOG)),
            wake: Notify::new(),
        }))
    }

    /// The signed-in accounts' hosts (for the PR view, #106).
    pub fn hosts(&self) -> &HostRegistry {
        &self.registry
    }

    /// The poll interval now, in milliseconds.
    fn interval_ms(&self) -> i64 {
        let pace = (self.pace)();
        let base = pace.interval_s.clamp(MIN_INTERVAL_S, MAX_INTERVAL_S);
        let focused = lock(&self.inner).focused && pace.attached;
        let secs = if focused {
            (base / 3).max(MIN_INTERVAL_S)
        } else if pace.idle {
            base * 5
        } else {
            base
        };
        i64::try_from(secs).unwrap_or(i64::MAX / 2) * 1000
    }

    /// Wake the loop: something changed what is due.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    // ---- the snapshot ------------------------------------------------------

    fn build(inner: &Inner) -> InboxSnapshot {
        let mut accounts = Vec::new();
        let mut totals: BTreeMap<SectionKey, u64> = BTreeMap::new();
        let mut rows: Vec<InboxRow> = Vec::new();
        for account in inner.accounts.values() {
            accounts.push(InboxAccount {
                provider: account.provider.clone(),
                host: account
                    .info
                    .as_ref()
                    .map_or_else(|| account.host_name.clone(), |i| i.host.clone()),
                user: account.user(),
                state: account.state.clone(),
                refreshed_at: account.snapshot.as_ref().map(|s| s.refreshed_at),
                capabilities: account
                    .host
                    .as_ref()
                    .map(|h| capabilities(h.capabilities())),
            });
            if account.state == AccountState::SignedOut {
                continue;
            }
            let Some(snapshot) = &account.snapshot else {
                continue;
            };
            for (k, n) in &snapshot.totals {
                *totals.entry(*k).or_default() += n;
            }
            for r in &snapshot.rows {
                let read_at = inner.read.get(&change_key(&r.change.id)).copied();
                let managed = inner.managed.get(&change_key(&r.change.id));
                rows.push(row_of(r, read_at, &inner.local, managed));
            }
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r.updated_at));
        let sections = SectionKey::ALL
            .iter()
            .map(|key| InboxSection {
                key: *key,
                total: totals.get(key).copied().unwrap_or(0),
                rows: rows
                    .iter()
                    .filter(|r| r.sections.contains(key))
                    .cloned()
                    .collect(),
            })
            .collect();
        InboxSnapshot { accounts, sections }
    }

    /// `inbox/get`.
    pub fn snapshot(&self) -> InboxSnapshot {
        Self::build(&lock(&self.inner))
    }

    /// Publish the snapshot on `inbox/changes` if it changed.
    fn publish(&self) {
        let snapshot = {
            let mut inner = lock(&self.inner);
            let snapshot = Self::build(&inner);
            if inner.published.as_ref() == Some(&snapshot) {
                return;
            }
            inner.published = Some(snapshot.clone());
            snapshot
        };
        self.changes.publish(InboxChanged { snapshot });
    }

    /// The `inbox/changes` feed.
    pub fn changes(&self, since: Option<u64>) -> Result<EventFeed<InboxChanged>, ErrorObject> {
        // The first subscriber sees changes from now on: mark what it got
        // from `inbox/get` as published.
        {
            let mut inner = lock(&self.inner);
            if inner.published.is_none() {
                inner.published = Some(Self::build(&inner));
            }
        }
        self.changes.subscribe(since)
    }

    // ---- local code ----------------------------------------------------------

    /// Rebuild the local mapping from the workspaces; publish if it changed.
    pub async fn refresh_local(&self) {
        let Some(workspaces) = &self.workspaces else {
            return;
        };
        let list = match workspaces.list().await {
            Ok(list) => list.workspaces,
            Err(e) => {
                tracing::debug!(error = %e.message, "cannot list workspaces for the inbox");
                return;
            }
        };
        let index = match tokio::task::spawn_blocking(move || LocalIndex::build(&list)).await {
            Ok(index) => index,
            Err(e) => {
                tracing::warn!(error = %e, "building the inbox's local mapping failed");
                return;
            }
        };
        {
            let mut inner = lock(&self.inner);
            if inner.local == index {
                return;
            }
            inner.local = index;
        }
        self.publish();
    }

    // ---- for the PR worktrees (#108) ---------------------------------------------

    /// What the last poll knows of change request `id`; `None` when it is
    /// not in an account's open list (it may be elsewhere, or closed).
    pub(crate) fn change_info(&self, id: &coqo_githost::ChangeRef) -> Option<ChangeInfo> {
        let inner = lock(&self.inner);
        inner
            .accounts
            .values()
            .filter_map(|a| a.snapshot.as_ref())
            .flat_map(|s| &s.rows)
            .find(|r| r.change.id == *id)
            .map(|r| ChangeInfo {
                title: r.change.title.clone(),
                head_sha: r.change.head_sha.clone(),
                head_repo: r.head_repo.clone(),
                open: r.change.state == coqo_githost::ChangeState::Open,
            })
    }

    /// The workspaces with a clone of `repo` (or of its fork `head_repo`),
    /// the main worktree's first.
    pub(crate) fn clones_of(
        &self,
        repo: &coqo_githost::RepoRef,
        head_repo: Option<&coqo_githost::RepoRef>,
    ) -> Vec<im::LocalProject> {
        lock(&self.inner)
            .local
            .find(repo, head_repo, None)
            .map(|m| m.projects)
            .unwrap_or_default()
    }

    /// The signed-in account's host that serves `repo`.
    pub(crate) fn host_of(&self, repo: &coqo_githost::RepoRef) -> Option<Arc<dyn GitHost>> {
        self.registry.get(repo.provider, &repo.host)
    }

    /// Now, by the inbox's clock.
    pub(crate) fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// Ticks after each round of polling.
    pub(crate) fn polls(&self) -> tokio::sync::watch::Receiver<u64> {
        self.polled.subscribe()
    }

    /// Set the worktrees Coqo made for change requests (by change key);
    /// publish if it changed.
    pub(crate) fn set_managed(&self, managed: HashMap<String, Managed>) {
        {
            let mut inner = lock(&self.inner);
            if inner.managed == managed {
                return;
            }
            inner.managed = managed;
        }
        self.publish();
    }

    // ---- routes ---------------------------------------------------------------

    /// `inbox/markRead`.
    pub fn mark_read(&self, p: &MarkReadParams) -> Result<(), ErrorObject> {
        let key = protocol_key(&p.id);
        {
            let mut inner = lock(&self.inner);
            let seen = inner
                .accounts
                .values()
                .filter_map(|a| a.snapshot.as_ref())
                .flat_map(|s| &s.rows)
                .find(|r| change_key(&r.change.id) == key)
                .map(|r| r.change.updated_at);
            let Some(updated_at) = seen else {
                return Ok(());
            };
            if inner.read.get(&key).is_some_and(|at| *at >= updated_at) {
                return Ok(());
            }
            inner
                .store
                .set_read(&[(key.clone(), updated_at)])
                .map_err(|e| storage_error(&e))?;
            inner.read.insert(key, updated_at);
        }
        self.publish();
        Ok(())
    }

    /// `inbox/focus`.
    pub fn focus(&self, p: &FocusParams) {
        let changed = {
            let mut inner = lock(&self.inner);
            std::mem::replace(&mut inner.focused, p.focused) != p.focused
        };
        if changed {
            self.wake();
        }
    }

    /// `inbox/refresh`: poll the matching accounts now (not before a rate
    /// limit's reset), and return the inbox.
    pub async fn refresh(&self, p: &RefreshParams) -> InboxSnapshot {
        {
            let mut inner = lock(&self.inner);
            for account in inner.accounts.values_mut() {
                let matches = p.provider.as_ref().is_none_or(|x| *x == account.provider)
                    && p.host
                        .as_ref()
                        .is_none_or(|h| h.eq_ignore_ascii_case(&account.host_name));
                if matches {
                    account.last_attempt = None;
                }
            }
        }
        self.sync_and_poll(Some(p)).await;
        self.refresh_local().await;
        self.snapshot()
    }

    // ---- polling ---------------------------------------------------------------

    /// Bring the accounts in line with auth's hosts: open the signed-in
    /// ones, mark the signed-out ones, forget the removed ones.
    async fn sync_accounts(&self) {
        let infos = match self.tokens.hosts().await {
            Ok(infos) => infos,
            Err(e) => {
                tracing::warn!(error = %e, "cannot list the code hosts for the inbox");
                return;
            }
        };
        let mut inner = lock(&self.inner);
        let mut seen = HashSet::new();
        for info in infos {
            let key = key_of(&info.provider, &info.host);
            seen.insert(key.clone());
            let account = inner
                .accounts
                .entry(key)
                .or_insert_with(|| Account::new(&info.provider, &info.host.to_ascii_lowercase()));
            account.info = Some(info.clone());
            if info.origin.is_none() {
                if let Some(kind) = ProviderKind::parse(&info.provider) {
                    self.registry.remove(kind, &info.host);
                }
                account.host = None;
                account.state = AccountState::SignedOut;
                continue;
            }
            if account.state == AccountState::SignedOut {
                // Signed in again: poll now.
                account.state = AccountState::Ok;
                account.last_attempt = None;
                account.hold_until = None;
            }
            if account.host.is_none() {
                match (self.opener)(&info, Arc::clone(&self.tokens)) {
                    Ok(host) => {
                        self.registry.insert(Arc::clone(&host));
                        account.host = Some(host);
                    }
                    Err(e) => {
                        account.state = AccountState::Error {
                            message: e.to_string(),
                        };
                    }
                }
            }
        }
        let gone: Vec<Key> = inner
            .accounts
            .keys()
            .filter(|k| !seen.contains(*k))
            .cloned()
            .collect();
        for key in gone {
            if let Some(account) = inner.accounts.remove(&key) {
                if let Some(kind) = ProviderKind::parse(&account.provider) {
                    self.registry.remove(kind, &account.host_name);
                }
                if let Err(e) = inner.store.remove_account(&key.0, &key.1) {
                    tracing::warn!(error = %e, "cannot forget an inbox account");
                }
            }
        }
    }

    /// Poll every account that is due now, and say when the next one is
    /// (Unix milliseconds). Never waits for a rate limit: a held account is
    /// skipped and its reset is the answer.
    pub async fn poll_due(&self) -> i64 {
        self.sync_and_poll(None).await
    }

    async fn sync_and_poll(&self, only: Option<&RefreshParams>) -> i64 {
        let _one = self.polling.lock().await;
        self.sync_accounts().await;
        let interval = self.interval_ms();
        let now = self.clock.now_ms();
        let due: Vec<(Key, Arc<dyn GitHost>)> = {
            let inner = lock(&self.inner);
            inner
                .accounts
                .iter()
                .filter(|(_, a)| a.state != AccountState::SignedOut)
                .filter(|(_, a)| {
                    only.is_none_or(|p| {
                        p.provider.as_ref().is_none_or(|x| *x == a.provider)
                            && p.host
                                .as_ref()
                                .is_none_or(|h| h.eq_ignore_ascii_case(&a.host_name))
                    })
                })
                .filter(|(_, a)| a.due_at(interval) <= now)
                .filter_map(|(k, a)| a.host.clone().map(|h| (k.clone(), h)))
                .collect()
        };
        for (key, host) in due {
            self.poll_account(&key, host, interval).await;
        }
        self.publish();
        self.polled.send_modify(|n| *n += 1);
        let inner = lock(&self.inner);
        inner
            .accounts
            .values()
            .filter(|a| a.host.is_some() && a.state != AccountState::SignedOut)
            .map(|a| a.due_at(interval))
            .min()
            .unwrap_or(now + interval)
    }

    fn with_account(&self, key: &Key, f: impl FnOnce(&mut Account)) {
        if let Some(a) = lock(&self.inner).accounts.get_mut(key) {
            f(a);
        }
    }

    /// The hold the host's quota asks for: until its backoff ends, or its
    /// reset when less is left than two polls or a twentieth of the quota.
    fn quota_hold(rl: &RateLimitState, now: i64) -> Option<i64> {
        if let Some(until) = rl.backoff_until.filter(|u| *u > now) {
            return Some(until);
        }
        let q = rl.graphql?;
        let reserve = (rl.last_graphql_cost.unwrap_or(1).max(1) * 2).max(q.limit / 20);
        (q.remaining < reserve && q.reset_at > now).then_some(q.reset_at)
    }

    async fn poll_account(&self, key: &Key, host: Arc<dyn GitHost>, interval: i64) {
        let now = self.clock.now_ms();
        if let Some(until) = Self::quota_hold(&host.rate_limit(), now) {
            tracing::info!(host = %key.1, until, "inbox: waiting for the rate limit's reset");
            self.with_account(key, |a| {
                a.hold_until = Some(until);
                a.state = AccountState::RateLimited { reset_at: until };
            });
            return;
        }
        self.with_account(key, |a| a.last_attempt = Some(now));

        // The user's login, once, to tell their own comments from others'.
        let ask_viewer = {
            let inner = lock(&self.inner);
            inner
                .accounts
                .get(key)
                .is_some_and(|a| a.user().is_none() && !a.viewer_asked)
        };
        let mut viewer = None;
        if ask_viewer {
            self.with_account(key, |a| a.viewer_asked = true);
            match host.viewer().await {
                Ok(account) => viewer = Some(account.login),
                Err(e) => tracing::debug!(host = %key.1, error = %e, "inbox: no viewer"),
            }
        }

        // The last poll's re-review rows, in case this one cannot read them.
        let previous_re_review: Vec<ChangeRequest> = {
            let inner = lock(&self.inner);
            inner
                .accounts
                .get(key)
                .and_then(|a| a.snapshot.as_ref())
                .map(|s| {
                    s.rows
                        .iter()
                        .filter(|r| r.sections.contains(&SectionKey::ReviewRequested))
                        .filter(|r| r.change.needs_re_review())
                        .map(|r| r.change.clone())
                        .collect()
                })
                .unwrap_or_default()
        };
        match self.fetch(&host, previous_re_review).await {
            Ok((totals, rows)) => self.merge(key, &host, viewer, totals, rows).await,
            Err(e) => self.failed(key, &e, interval),
        }
        let rl = host.rate_limit();
        if let Some(q) = rl.graphql {
            tracing::debug!(
                host = %key.1,
                remaining = q.remaining,
                limit = q.limit,
                reset_at = q.reset_at,
                cost = ?rl.last_graphql_cost,
                "inbox polled"
            );
        }
    }

    /// The first page of the changes the user has reviewed.
    async fn reviewed(&self, host: &Arc<dyn GitHost>) -> Result<Vec<ChangeRequest>, GitHostError> {
        let search = ChangeSearch::first_page(ChangeQuery::open(ChangeFilter::ReviewedByMe));
        let mut pages = host.search_changes(std::slice::from_ref(&search)).await?;
        Ok(pages.pop().map(|p| p.items).unwrap_or_default())
    }

    /// Every section in one search, then the further pages of long ones,
    /// then the changes that need another review. `previous_re_review` is
    /// the last poll's, used when they cannot be read this time.
    async fn fetch(
        &self,
        host: &Arc<dyn GitHost>,
        previous_re_review: Vec<ChangeRequest>,
    ) -> Result<(BTreeMap<SectionKey, u64>, Vec<StoredRow>), GitHostError> {
        let searches: Vec<ChangeSearch> = SectionKey::ALL
            .iter()
            .map(|k| ChangeSearch::first_page(ChangeQuery::open(filter_of(*k))))
            .collect();
        let mut pages = host.search_changes(&searches).await?;
        let mut totals = BTreeMap::new();
        let mut found: Vec<(SectionKey, Vec<ChangeRequest>)> = Vec::new();
        let mut more: Vec<(usize, ChangeSearch)> = Vec::new();
        for (i, key) in SectionKey::ALL.iter().enumerate() {
            let page = std::mem::replace(
                pages.get_mut(i).ok_or_else(|| GitHostError::Protocol {
                    host: host.provider().host.clone(),
                    message: "a section's search is missing".into(),
                })?,
                coqo_githost::Page {
                    items: Vec::new(),
                    next: None,
                    total: None,
                },
            );
            totals.insert(*key, page.total.unwrap_or(page.items.len() as u64));
            if let Some(next) = page.next.clone()
                && page.items.len() < MAX_ROWS
            {
                more.push((i, ChangeSearch::after(searches[i].query.clone(), next)));
            }
            found.push((*key, page.items));
        }
        while !more.is_empty() {
            let batch: Vec<ChangeSearch> = more.iter().map(|(_, s)| s.clone()).collect();
            let pages = host.search_changes(&batch).await?;
            let mut next_more = Vec::new();
            for ((i, search), page) in more.into_iter().zip(pages) {
                found[i].1.extend(page.items);
                if let Some(next) = page.next
                    && found[i].1.len() < MAX_ROWS
                {
                    next_more.push((i, ChangeSearch::after(search.query, next)));
                }
            }
            more = next_more;
        }
        // Reviewed by the user, with commits after their latest review: back
        // in "Review requested" as needing another look. A submitted review
        // ends the host's review request, so such a change is only found by
        // a search of its own. It is a request of its own too, after the
        // sections': together they were too heavy for GitHub (502), and the
        // sections must not depend on it. Newest first, one page, so the
        // changes that moved on recently are the ones kept.
        let reviewed = match self.reviewed(host).await {
            Ok(reviewed) => reviewed,
            Err(e @ GitHostError::RateLimited { .. }) => return Err(e),
            Err(e) => {
                tracing::info!(
                    host = %host.provider().host,
                    error = %e,
                    "inbox: the reviewed changes could not be read; keeping the last ones"
                );
                previous_re_review
            }
        };
        if let Some((_, items)) = found
            .iter_mut()
            .find(|(k, _)| *k == SectionKey::ReviewRequested)
        {
            let mut added = 0;
            for change in reviewed.into_iter().filter(ChangeRequest::needs_re_review) {
                match items.iter_mut().find(|c| c.id == change.id) {
                    // Requested again as well: one row, which knows the
                    // user's review.
                    Some(listed) => *listed = change,
                    None => {
                        items.push(change);
                        added += 1;
                    }
                }
            }
            *totals.entry(SectionKey::ReviewRequested).or_insert(0) += added;
        }
        // One row per change request, listing its sections.
        let mut rows: Vec<StoredRow> = Vec::new();
        let mut at: HashMap<coqo_githost::ChangeRef, usize> = HashMap::new();
        for (key, items) in found {
            for change in items.into_iter().take(MAX_ROWS) {
                match at.get(&change.id) {
                    Some(i) => {
                        if !rows[*i].sections.contains(&key) {
                            rows[*i].sections.push(key);
                        }
                    }
                    None => {
                        at.insert(change.id.clone(), rows.len());
                        rows.push(StoredRow {
                            change,
                            sections: vec![key],
                            head_ref: None,
                            head_repo: None,
                            details_of: None,
                        });
                    }
                }
            }
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r.change.updated_at));
        Ok((totals, rows))
    }

    async fn merge(
        &self,
        key: &Key,
        host: &Arc<dyn GitHost>,
        viewer: Option<String>,
        totals: BTreeMap<SectionKey, u64>,
        mut rows: Vec<StoredRow>,
    ) {
        let now = self.clock.now_ms();
        let previous: Option<AccountSnapshot> = {
            let inner = lock(&self.inner);
            inner.accounts.get(key).and_then(|a| a.snapshot.clone())
        };
        let old: HashMap<&coqo_githost::ChangeRef, &StoredRow> = previous
            .iter()
            .flat_map(|s| &s.rows)
            .map(|r| (&r.change.id, r))
            .collect();
        // Keep the details already fetched for an unchanged row.
        for row in &mut rows {
            if let Some(was) = old.get(&row.change.id) {
                row.head_ref.clone_from(&was.head_ref);
                row.head_repo.clone_from(&was.head_repo);
                row.details_of.clone_from(&was.details_of);
            }
        }
        let stale: Vec<coqo_githost::ChangeRef> = rows
            .iter()
            .filter(|r| !r.details_current())
            .map(|r| r.change.id.clone())
            .collect();
        if !stale.is_empty() {
            match host.change_details(&stale).await {
                Ok(details) => {
                    let by_id: HashMap<_, _> = details
                        .into_iter()
                        .filter_map(Result::ok)
                        .map(|d| (d.summary.id.clone(), d))
                        .collect();
                    for row in &mut rows {
                        if let Some(d) = by_id.get(&row.change.id) {
                            row.head_ref = Some(d.head_ref.clone());
                            row.head_repo.clone_from(&d.head_repo);
                            row.details_of =
                                Some((row.change.updated_at, row.change.head_sha.clone()));
                        }
                    }
                }
                // The rows still show; their details come next poll.
                Err(e) => tracing::debug!(host = %key.1, error = %e, "inbox: no details"),
            }
        }

        let user = {
            let inner = lock(&self.inner);
            viewer.or_else(|| inner.accounts.get(key).and_then(Account::user))
        };
        let actions: Vec<Action> = match &previous {
            None => Vec::new(),
            Some(previous) => {
                let ids: HashSet<&coqo_githost::ChangeRef> =
                    rows.iter().map(|r| &r.change.id).collect();
                let mut actions: Vec<Action> = rows
                    .iter()
                    .flat_map(|r| {
                        notify::changed(old.get(&r.change.id).copied(), r, user.as_deref())
                    })
                    .collect();
                actions.extend(
                    previous
                        .rows
                        .iter()
                        .filter(|r| !ids.contains(&r.change.id))
                        .flat_map(notify::gone),
                );
                actions
            }
        };

        let snapshot = AccountSnapshot {
            user: user.clone(),
            refreshed_at: now,
            totals,
            rows,
        };
        {
            let mut inner = lock(&self.inner);
            let first = previous.is_none();
            let prefix = format!("{}:{}/", key.0, key.1);
            let current: HashSet<String> = snapshot
                .rows
                .iter()
                .map(|r| change_key(&r.change.id))
                .collect();
            // An account's first sync: the user has seen these.
            if first {
                let marks: Vec<(String, i64)> = snapshot
                    .rows
                    .iter()
                    .map(|r| (change_key(&r.change.id), r.change.updated_at))
                    .filter(|(k, _)| !inner.read.contains_key(k))
                    .collect();
                if let Err(e) = inner.store.set_read(&marks) {
                    tracing::warn!(error = %e, "cannot store the inbox's read marks");
                }
                inner.read.extend(marks);
            }
            let forget: Vec<String> = inner
                .read
                .keys()
                .filter(|k| k.starts_with(&prefix) && !current.contains(*k))
                .cloned()
                .collect();
            if !forget.is_empty() {
                if let Err(e) = inner.store.forget_read(&forget) {
                    tracing::warn!(error = %e, "cannot forget old read marks");
                }
                for k in &forget {
                    inner.read.remove(k);
                }
            }
            if let Err(e) = inner.store.save_account(&key.0, &key.1, &snapshot) {
                tracing::warn!(error = %e, "cannot store the inbox snapshot");
            }
            if let Some(a) = inner.accounts.get_mut(key) {
                a.snapshot = Some(snapshot);
                a.state = AccountState::Ok;
                a.failures = 0;
                a.hold_until = None;
            }
        }
        self.alert(actions);
    }

    fn failed(&self, key: &Key, e: &GitHostError, interval: i64) {
        let now = self.clock.now_ms();
        tracing::info!(host = %key.1, error = %e, "inbox poll failed");
        self.with_account(key, |a| match e {
            GitHostError::RateLimited { reset_at, .. } => {
                a.hold_until = Some(*reset_at);
                a.state = AccountState::RateLimited {
                    reset_at: *reset_at,
                };
            }
            e => {
                if e.is_transient() {
                    // The interval, then twice that, four times… up to
                    // 15 minutes.
                    a.failures = a.failures.saturating_add(1);
                    let factor = 1i64 << (a.failures - 1).min(10);
                    let backoff = interval
                        .saturating_mul(factor)
                        .min(MAX_BACKOFF_MS)
                        .max(interval);
                    a.hold_until = Some(now + backoff);
                }
                a.state = AccountState::Error {
                    message: e.to_string(),
                };
            }
        });
    }

    fn alert(&self, actions: Vec<Action>) {
        let Some(alerts) = &self.alerts else {
            return;
        };
        for action in actions {
            let result = match action {
                Action::Raise(new) => alerts.raise(new).map(drop),
                Action::Again(new) => alerts
                    .resolve(&new.source, &new.key)
                    .and_then(|_| alerts.raise(new))
                    .map(drop),
                Action::Resolve { source, key } => alerts.resolve(source, &key).map(drop),
            };
            if let Err(e) = result {
                tracing::warn!(error = %e, "cannot raise an inbox alert");
            }
        }
    }

    // ---- the loop ----------------------------------------------------------------

    /// Poll in the background until `shutdown`: what is due, then wait
    /// until the next is (or [`Self::wake`]). `code_hosts` ticks when an
    /// account is added, signed in or out.
    pub fn spawn(
        self: &Arc<Self>,
        shutdown: CancellationToken,
        mut code_hosts: Option<tokio::sync::watch::Receiver<u64>>,
    ) {
        let svc = Arc::clone(self);
        let stop = shutdown.clone();
        tokio::spawn(async move {
            let shutdown = stop;
            svc.refresh_local().await;
            loop {
                let next = svc.poll_due().await;
                svc.refresh_local().await;
                let wait =
                    (next - svc.clock.now_ms()).clamp(MIN_WAIT_MS, MAX_INTERVAL_S as i64 * 5000);
                let hosts_changed = async {
                    match &mut code_hosts {
                        Some(rx) => {
                            if rx.changed().await.is_err() {
                                std::future::pending::<()>().await;
                            }
                        }
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    () = tokio::time::sleep(Duration::from_millis(u64::try_from(wait).unwrap_or(1000))) => {}
                    () = svc.wake.notified() => {}
                    () = hosts_changed => {}
                }
            }
        });
        if let Some(workspaces) = self.workspaces.clone() {
            let svc = Arc::clone(self);
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                let Ok(feed) = workspaces
                    .events(EventsParams { workspace: None }, None)
                    .await
                else {
                    return;
                };
                let mut events = feed.events;
                loop {
                    tokio::select! {
                        () = shutdown.cancelled() => break,
                        event = events.next() => match event {
                            None => break,
                            Some(Ok(e)) if matches!(e.event, WorkspaceEvent::StateChanged { .. }) => {}
                            Some(_) => svc.refresh_local().await,
                        }
                    }
                }
            });
        }
    }
}

/// The daemon's inbox: over `ctx`'s database and code hosts, mapping rows
/// to `workspaces`, reading the interval from `settings`, raising alerts on
/// `alerts`. Polls in the background until shutdown.
pub fn open(
    ctx: &crate::DaemonContext,
    workspaces: Arc<WorkspaceService>,
    settings: Arc<crate::settings::SettingsService>,
    alerts: Arc<AlertService>,
) -> anyhow::Result<Arc<InboxService>> {
    let activity = ctx.activity.clone();
    let pace: PaceSource = Arc::new(move || {
        let interval_s = settings
            .set_value(None, POLL_INTERVAL)
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_INTERVAL_S);
        let snapshot = activity.snapshot();
        Pace {
            interval_s,
            attached: snapshot.connections > 0,
            idle: snapshot.phase == coqo_protocol::daemon::IdlePhase::ServicesStopped,
        }
    });
    let svc = InboxService::open(
        &ctx.data.global_db(),
        InboxConfig {
            tokens: Arc::new(ctx.code_hosts.clone()),
            opener: registry_opener(Arc::clone(&ctx.git_hosts)),
            registry: Arc::clone(&ctx.git_hosts),
            alerts: Some(alerts),
            workspaces: Some(workspaces),
            pace,
            clock: Arc::new(SystemClock),
        },
    )?;
    svc.spawn(ctx.shutdown.clone(), Some(ctx.code_hosts.subscribe()));
    Ok(svc)
}

/// Register `inbox/*` on `router`.
pub fn register(router: Router, svc: Arc<InboxService>) -> Router {
    let get = Arc::clone(&svc);
    let refresh = Arc::clone(&svc);
    let focus = Arc::clone(&svc);
    let read = Arc::clone(&svc);
    let changes = svc;
    router
        .method_with::<im::Get, _, _>(Access::daemon(), move |_, ()| {
            std::future::ready(Ok(get.snapshot()))
        })
        .method_with::<im::Refresh, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&refresh);
            async move { Ok(svc.refresh(&p).await) }
        })
        .method_with::<im::Focus, _, _>(Access::daemon(), move |_, p| {
            focus.focus(&p);
            std::future::ready(Ok(()))
        })
        .method_with::<im::MarkRead, _, _>(Access::daemon(), move |_, p| {
            std::future::ready(read.mark_read(&p))
        })
        .topic_with::<im::Changes, _, _>(Access::daemon(), move |_, (), since| {
            std::future::ready(changes.changes(since))
        })
}
