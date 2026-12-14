// SPDX-License-Identifier: Apache-2.0

//! The inbox's poller, store, local mapping and alerts, against a mock
//! [`GitHost`] and a controllable clock: no network, no sleeps.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use coqo_githost::auth::{GITHUB, StaticTokens};
use coqo_githost::{
    Account, AccountKind, Capabilities, ChangeActivity, ChangeDetails, ChangeFilter, ChangeRef,
    ChangeRequest, ChangeSearch, ChangeState, ChangedFile, CheckCounts, CheckState, Checks,
    CloneUrls, Comment, CommentId, Cursor, GitHost, GitHostError, MergeState, Mergeable, NewThread,
    Page, Provider, ProviderKind, Quota, RateLimitKind, RateLimitState, RepoRef, Review,
    ReviewBrief, ReviewId, ReviewState, ReviewThread, ThreadComment, ThreadId, TimelineItem,
    TokenSource, Verdict,
};
use coqo_protocol::methods::alerts::{Alert, AlertKind, AlertTarget, ListParams};
use coqo_protocol::methods::inbox::{
    self as im, AccountState, ChecksState, FocusParams, InboxRow, InboxSnapshot, MarkReadParams,
    RefreshParams, SectionKey,
};
use coqo_protocol::methods::workspace::OpenParams;
use coqo_protocol::{Client, ClientConfig, Router, Server, ServerConfig};
use coqo_storage::DataDirs;
use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use tempfile::TempDir;

use super::*;
use crate::alerts::AlertService;
use crate::auth::Auth;

/// 2026-11-29T10:00:00Z.
pub(crate) const T0: i64 = 1_795_946_400_000;
pub(crate) const MINUTE: i64 = 60_000;

// ---- a mock host -------------------------------------------------------------------

#[derive(Debug, Default)]
pub(crate) struct MockState {
    pub(crate) sections: HashMap<ChangeFilter, Vec<ChangeRequest>>,
    pub(crate) head_refs: HashMap<ChangeRef, String>,
    /// Change requests no longer in any section (merged or closed): their
    /// details still answer.
    pub(crate) closed: Vec<ChangeRequest>,
    /// Page size the mock answers with (at most the asked one).
    pub(crate) page: Option<usize>,
    /// `search_changes` calls, and how many searches each held.
    pub(crate) searches: Vec<usize>,
    /// `search_changes` calls for the changes the user reviewed: a request
    /// of their own, counted apart from the sections'.
    pub(crate) reviewed_searches: usize,
    /// Fails the next reviewed-changes search only.
    pub(crate) fail_reviewed: Option<GitHostError>,
    pub(crate) details: Vec<Vec<ChangeRef>>,
    pub(crate) viewer_calls: usize,
    pub(crate) fail: Option<GitHostError>,
    pub(crate) rate: RateLimitState,
}

#[derive(Debug)]
pub(crate) struct MockHost {
    pub(crate) provider: Provider,
    pub(crate) state: Mutex<MockState>,
}

impl MockHost {
    pub(crate) fn new(host: &str) -> Arc<Self> {
        Arc::new(Self {
            provider: Provider {
                kind: ProviderKind::Github,
                host: host.into(),
                web_url: format!("https://{host}"),
            },
            state: Mutex::new(MockState::default()),
        })
    }

    pub(crate) fn state(&self) -> std::sync::MutexGuard<'_, MockState> {
        self.state.lock().unwrap()
    }

    pub(crate) fn set(&self, filter: ChangeFilter, changes: Vec<ChangeRequest>) {
        self.state().sections.insert(filter, changes);
    }

    /// Change the request `number` in every section.
    pub(crate) fn update(&self, number: u64, f: impl Fn(&mut ChangeRequest)) {
        for list in self.state().sections.values_mut() {
            for c in list.iter_mut().filter(|c| c.id.number == number) {
                f(c);
            }
        }
    }

    fn searches(&self) -> usize {
        self.state().searches.len()
    }
}

fn unsupported<T>() -> coqo_githost::Result<T> {
    Err(GitHostError::Unsupported {
        provider: "mock".into(),
        what: "not in the mock".into(),
    })
}

impl GitHost for MockHost {
    fn provider(&self) -> &Provider {
        &self.provider
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            pending_reviews: true,
            review_verdicts: true,
            request_changes: true,
            resolvable_threads: true,
            multi_line_threads: true,
            file_threads: true,
            suggestions: true,
            edit_comments: true,
            delete_comments: true,
            checks: true,
            drafts: true,
            batched_search: true,
            create_changes: true,
        }
    }

    fn head_refspec(&self, change: &ChangeRef) -> Option<String> {
        Some(format!("refs/pull/{}/head", change.number))
    }

    fn rate_limit(&self) -> RateLimitState {
        self.state().rate
    }

    fn viewer(&self) -> BoxFuture<'_, coqo_githost::Result<Account>> {
        self.state().viewer_calls += 1;
        Box::pin(async {
            Ok(Account {
                login: "me".into(),
                kind: AccountKind::User,
            })
        })
    }

    fn search_changes<'a>(
        &'a self,
        searches: &'a [ChangeSearch],
    ) -> BoxFuture<'a, coqo_githost::Result<Vec<Page<ChangeRequest>>>> {
        let mut s = self.state();
        let reviewed = searches
            .iter()
            .all(|x| x.query.filter == ChangeFilter::ReviewedByMe);
        let fail = if reviewed {
            s.reviewed_searches += 1;
            s.fail_reviewed.take()
        } else {
            s.searches.push(searches.len());
            s.fail.take()
        };
        let result = match fail {
            Some(e) => Err(e),
            None => Ok(searches
                .iter()
                .map(|search| {
                    let all = s
                        .sections
                        .get(&search.query.filter)
                        .cloned()
                        .unwrap_or_default();
                    let start: usize = search
                        .after
                        .as_ref()
                        .map_or(0, |c| c.as_str().parse().unwrap());
                    let size = s
                        .page
                        .unwrap_or(search.first as usize)
                        .min(search.first as usize);
                    let items: Vec<_> = all.iter().skip(start).take(size).cloned().collect();
                    let end = start + items.len();
                    Page {
                        next: (end < all.len()).then(|| Cursor(end.to_string())),
                        total: Some(all.len() as u64),
                        items,
                    }
                })
                .collect()),
        };
        Box::pin(async move { result })
    }

    fn change_details<'a>(
        &'a self,
        changes: &'a [ChangeRef],
    ) -> BoxFuture<'a, coqo_githost::Result<Vec<coqo_githost::Result<ChangeDetails>>>> {
        let mut s = self.state();
        s.details.push(changes.to_vec());
        let all: Vec<ChangeRequest> = s
            .sections
            .values()
            .flatten()
            .chain(s.closed.iter())
            .cloned()
            .collect();
        let out = changes
            .iter()
            .map(|id| {
                let summary = all.iter().find(|c| c.id == *id).cloned().ok_or_else(|| {
                    GitHostError::NotFound {
                        what: id.to_string(),
                    }
                })?;
                Ok(details(
                    summary,
                    s.head_refs
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| format!("pr-{}", id.number)),
                ))
            })
            .collect();
        Box::pin(async move { Ok(out) })
    }

    fn merge_base<'a>(
        &'a self,
        _: &'a RepoRef,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<String>> {
        Box::pin(async { unsupported() })
    }

    fn files<'a>(
        &'a self,
        _: &'a ChangeRef,
        _: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<ChangedFile>>> {
        Box::pin(async { unsupported() })
    }

    fn file_at<'a>(
        &'a self,
        _: &'a RepoRef,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<Option<Vec<u8>>>> {
        Box::pin(async { unsupported() })
    }

    fn threads<'a>(
        &'a self,
        _: &'a ChangeRef,
        _: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<ReviewThread>>> {
        Box::pin(async { unsupported() })
    }

    fn reviews<'a>(
        &'a self,
        _: &'a ChangeRef,
        _: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<Review>>> {
        Box::pin(async { unsupported() })
    }

    fn checks<'a>(
        &'a self,
        _: &'a ChangeRef,
        _: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Checks>> {
        Box::pin(async { unsupported() })
    }

    fn conversation<'a>(
        &'a self,
        _: &'a ChangeRef,
        _: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<TimelineItem>>> {
        Box::pin(async { unsupported() })
    }

    fn pending_review<'a>(
        &'a self,
        _: &'a ChangeRef,
    ) -> BoxFuture<'a, coqo_githost::Result<Option<Review>>> {
        Box::pin(async { unsupported() })
    }

    fn start_review<'a>(
        &'a self,
        _: &'a ChangeRef,
        _: Option<&'a str>,
    ) -> BoxFuture<'a, coqo_githost::Result<Review>> {
        Box::pin(async { unsupported() })
    }

    fn add_thread<'a>(
        &'a self,
        _: &'a ReviewId,
        _: &'a NewThread,
    ) -> BoxFuture<'a, coqo_githost::Result<ReviewThread>> {
        Box::pin(async { unsupported() })
    }

    fn reply<'a>(
        &'a self,
        _: &'a ThreadId,
        _: Option<&'a ReviewId>,
        _: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<ThreadComment>> {
        Box::pin(async { unsupported() })
    }

    fn edit_review_comment<'a>(
        &'a self,
        _: &'a CommentId,
        _: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<ThreadComment>> {
        Box::pin(async { unsupported() })
    }

    fn delete_review_comment<'a>(
        &'a self,
        _: &'a CommentId,
    ) -> BoxFuture<'a, coqo_githost::Result<()>> {
        Box::pin(async { unsupported() })
    }

    fn set_thread_resolved<'a>(
        &'a self,
        _: &'a ThreadId,
        _: bool,
    ) -> BoxFuture<'a, coqo_githost::Result<()>> {
        Box::pin(async { unsupported() })
    }

    fn submit_review<'a>(
        &'a self,
        _: &'a ReviewId,
        _: Verdict,
        _: Option<&'a str>,
    ) -> BoxFuture<'a, coqo_githost::Result<Review>> {
        Box::pin(async { unsupported() })
    }

    fn discard_review<'a>(&'a self, _: &'a ReviewId) -> BoxFuture<'a, coqo_githost::Result<()>> {
        Box::pin(async { unsupported() })
    }

    fn post_comment<'a>(
        &'a self,
        _: &'a ChangeRef,
        _: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<Comment>> {
        Box::pin(async { unsupported() })
    }

    fn edit_comment<'a>(
        &'a self,
        _: &'a CommentId,
        _: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<Comment>> {
        Box::pin(async { unsupported() })
    }
}

pub(crate) fn repo(host: &str, name: &str) -> RepoRef {
    RepoRef::new(ProviderKind::Github, host, "acme", name)
}

/// Change request `number` of `acme/<name>` on `host`.
pub(crate) fn pr_on(host: &str, name: &str, number: u64, updated_at: i64) -> ChangeRequest {
    ChangeRequest {
        id: ChangeRef::new(repo(host, name), number),
        title: format!("Change {number}"),
        url: format!("https://{host}/acme/{name}/pull/{number}"),
        state: ChangeState::Open,
        draft: false,
        author: Some(Account {
            login: "alice".into(),
            kind: AccountKind::User,
        }),
        created_at: updated_at - MINUTE,
        updated_at,
        additions: 10,
        deletions: 2,
        changed_files: 1,
        head_sha: format!("{number:040}"),
        review_decision: None,
        checks: Some(CheckState::Success),
        check_counts: Some(CheckCounts {
            total: 3,
            passing: 3,
            failing: 0,
            pending: 0,
        }),
        activity: Some(ChangeActivity::default()),
        review_requests: Vec::new(),
        clone_urls: CloneUrls {
            https: Some(format!("https://{host}/acme/{name}.git")),
            ssh: Some(format!("git@{host}:acme/{name}.git")),
        },
        provider_data: serde_json::Value::Null,
    }
}

pub(crate) fn pr(number: u64, updated_at: i64) -> ChangeRequest {
    pr_on("github.com", "app", number, updated_at)
}

pub(crate) fn details(summary: ChangeRequest, head_ref: String) -> ChangeDetails {
    ChangeDetails {
        summary,
        body: String::new(),
        base_ref: "main".into(),
        head_ref,
        base_sha: "b".repeat(40),
        head_repo: None,
        mergeable: Mergeable::Mergeable,
        merge_state: MergeState::Clean,
        labels: Vec::new(),
        assignees: Vec::new(),
        closed_at: None,
        merged_at: None,
        provider_data: serde_json::Value::Null,
    }
}

// ---- the fixture ---------------------------------------------------------------------

#[derive(Debug)]
pub(crate) struct ManualClock(pub(crate) AtomicI64);

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

pub(crate) struct Fixture {
    pub(crate) _tmp: TempDir,
    pub(crate) db: PathBuf,
    pub(crate) clock: Arc<ManualClock>,
    pub(crate) hosts: HashMap<String, Arc<MockHost>>,
    pub(crate) opened: Arc<AtomicUsize>,
    pub(crate) tokens: Arc<dyn TokenSource>,
    pub(crate) alerts: Arc<AlertService>,
    pub(crate) workspaces: Option<Arc<WorkspaceService>>,
    pub(crate) svc: Arc<InboxService>,
}

pub(crate) fn tokens(hosts: &[&str]) -> Arc<dyn TokenSource> {
    let mut t = StaticTokens::new();
    for h in hosts {
        t = t.with(GITHUB, h, &format!("https://{h}/api/v3"), "token");
    }
    Arc::new(t)
}

impl Fixture {
    pub(crate) fn new(tokens: Arc<dyn TokenSource>, hosts: &[&str]) -> Self {
        Self::build(TempDir::new().unwrap(), tokens, hosts, None)
    }

    pub(crate) fn build(
        tmp: TempDir,
        tokens: Arc<dyn TokenSource>,
        hosts: &[&str],
        workspaces: Option<Arc<WorkspaceService>>,
    ) -> Self {
        let db = tmp.path().join("coqo.db");
        let hosts: HashMap<String, Arc<MockHost>> = hosts
            .iter()
            .map(|h| ((*h).to_owned(), MockHost::new(h)))
            .collect();
        let clock = Arc::new(ManualClock(AtomicI64::new(T0)));
        let opened = Arc::new(AtomicUsize::new(0));
        let alerts = AlertService::open(&db, None).unwrap();
        let svc = Self::service(&db, &tokens, &hosts, &clock, &opened, &alerts, &workspaces);
        Self {
            _tmp: tmp,
            db,
            clock,
            hosts,
            opened,
            tokens,
            alerts,
            workspaces,
            svc,
        }
    }

    fn service(
        db: &Path,
        tokens: &Arc<dyn TokenSource>,
        hosts: &HashMap<String, Arc<MockHost>>,
        clock: &Arc<ManualClock>,
        opened: &Arc<AtomicUsize>,
        alerts: &Arc<AlertService>,
        workspaces: &Option<Arc<WorkspaceService>>,
    ) -> Arc<InboxService> {
        let mocks = hosts.clone();
        let count = Arc::clone(opened);
        let opener: Opener = Arc::new(move |info, _tokens| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::clone(&mocks[&info.host]) as Arc<dyn GitHost>)
        });
        InboxService::open(
            db,
            InboxConfig {
                tokens: Arc::clone(tokens),
                opener,
                registry: Arc::new(HostRegistry::new()),
                alerts: Some(Arc::clone(alerts)),
                workspaces: workspaces.clone(),
                pace: Arc::new(Pace::default),
                clock: Arc::clone(clock) as Arc<dyn Clock>,
            },
        )
        .unwrap()
    }

    /// The daemon restarts: a new service on the same database.
    fn restart(&mut self) {
        self.svc = Self::service(
            &self.db,
            &self.tokens,
            &self.hosts,
            &self.clock,
            &self.opened,
            &self.alerts,
            &self.workspaces,
        );
    }

    pub(crate) fn host(&self, name: &str) -> &Arc<MockHost> {
        &self.hosts[name]
    }

    pub(crate) fn gh(&self) -> &Arc<MockHost> {
        self.host("github.com")
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    pub(crate) fn advance(&self, ms: i64) {
        self.clock.0.fetch_add(ms, Ordering::SeqCst);
    }

    /// Wait out the interval and poll.
    pub(crate) async fn tick(&self) -> i64 {
        self.advance(MINUTE);
        self.svc.poll_due().await
    }

    fn alerts(&self) -> Vec<Alert> {
        self.alerts.list(ListParams::default()).unwrap().alerts
    }

    fn active(&self, source: &str) -> Vec<Alert> {
        self.alerts()
            .into_iter()
            .filter(|a| a.source == source && a.is_active())
            .collect()
    }
}

fn section(s: &InboxSnapshot, key: SectionKey) -> &im::InboxSection {
    s.sections.iter().find(|x| x.key == key).unwrap()
}

fn row(s: &InboxSnapshot, number: u64) -> &InboxRow {
    s.sections
        .iter()
        .flat_map(|x| &x.rows)
        .find(|r| r.number == number)
        .unwrap_or_else(|| panic!("no row #{number}"))
}

// ---- polling -----------------------------------------------------------------------------

#[tokio::test]
async fn one_search_per_host_per_tick() {
    let fx = Fixture::new(
        tokens(&["github.com", "ghe.example.com"]),
        &["github.com", "ghe.example.com"],
    );
    fx.gh().set(ChangeFilter::ReviewRequested, vec![pr(1, T0)]);
    fx.gh().set(ChangeFilter::Authored, vec![pr(2, T0)]);
    fx.host("ghe.example.com").set(
        ChangeFilter::Assigned,
        vec![pr_on("ghe.example.com", "svc", 3, T0)],
    );

    let next = fx.svc.poll_due().await;
    for host in ["github.com", "ghe.example.com"] {
        let s = fx.host(host).state();
        assert_eq!(s.searches, [4], "{host}: one call with every section");
    }
    assert_eq!(next, T0 + MINUTE, "the next poll is an interval away");
    assert_eq!(fx.opened.load(Ordering::SeqCst), 2);

    // Not due yet: nothing is asked.
    fx.advance(MINUTE / 2);
    fx.svc.poll_due().await;
    assert_eq!(fx.gh().searches(), 1);

    fx.advance(MINUTE / 2);
    fx.svc.poll_due().await;
    assert_eq!(fx.gh().searches(), 2);
    assert_eq!(fx.host("ghe.example.com").searches(), 2);
    assert_eq!(fx.opened.load(Ordering::SeqCst), 2, "hosts stay open");

    let snap = fx.svc.snapshot();
    assert_eq!(snap.accounts.len(), 2);
    assert!(snap.accounts.iter().all(|a| a.state == AccountState::Ok));
    assert_eq!(snap.accounts[0].user.as_deref(), Some("me"));
    assert!(snap.accounts[0].capabilities.is_some_and(|c| c.checks));
    assert_eq!(section(&snap, SectionKey::Assigned).rows[0].number, 3);
    assert_eq!(section(&snap, SectionKey::Assigned).total, 1);
    assert_eq!(
        fx.gh().state().viewer_calls,
        1,
        "the user's login is asked once"
    );
}

#[tokio::test]
async fn long_sections_page_without_a_request_per_row() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    let many: Vec<_> = (1..=150).map(|n| pr(n, T0 - n as i64)).collect();
    fx.gh().set(ChangeFilter::Mentioned, many);
    fx.gh().state().page = Some(50);
    fx.svc.poll_due().await;
    let s = fx.gh().state();
    assert_eq!(
        s.searches,
        [4, 1, 1],
        "two more pages of the one long section"
    );
    assert_eq!(s.details.len(), 1, "details in one call");
    assert_eq!(s.details[0].len(), 150);
    drop(s);
    let snap = fx.svc.snapshot();
    let mentioned = section(&snap, SectionKey::Mentioned);
    assert_eq!((mentioned.total, mentioned.rows.len()), (150, 150));
    assert_eq!(mentioned.rows[0].number, 1, "newest first");
}

#[tokio::test]
async fn details_are_fetched_only_when_a_row_changes() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    fx.gh().set(
        ChangeFilter::Authored,
        vec![pr(1, T0), pr(2, T0), pr(3, T0)],
    );
    fx.svc.poll_due().await;
    assert_eq!(fx.gh().state().details.len(), 1);
    assert_eq!(row(&fx.svc.snapshot(), 2).head_ref.as_deref(), Some("pr-2"));

    fx.tick().await;
    assert_eq!(fx.gh().searches(), 2);
    assert_eq!(
        fx.gh().state().details.len(),
        1,
        "nothing changed: no details"
    );

    fx.gh().update(2, |c| c.updated_at = T0 + 1);
    fx.gh().update(3, |c| c.head_sha = "f".repeat(40));
    fx.gh().state().head_refs.insert(
        ChangeRef::new(repo("github.com", "app"), 3),
        "renamed".into(),
    );
    fx.tick().await;
    let s = fx.gh().state();
    assert_eq!(s.details.len(), 2);
    let numbers: Vec<u64> = s.details[1].iter().map(|c| c.number).collect();
    assert_eq!(numbers, [2, 3], "only the changed rows");
    drop(s);
    assert_eq!(
        row(&fx.svc.snapshot(), 3).head_ref.as_deref(),
        Some("renamed")
    );
}

#[tokio::test]
async fn a_rate_limit_waits_until_its_reset() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    fx.gh().set(ChangeFilter::Authored, vec![pr(1, T0)]);
    fx.svc.poll_due().await;

    let reset = T0 + 30 * MINUTE;
    fx.gh().state().fail = Some(GitHostError::RateLimited {
        host: "github.com".into(),
        kind: RateLimitKind::Primary,
        reset_at: reset,
    });
    let next = fx.tick().await;
    assert_eq!(next, reset, "the loop sleeps until the reset");
    let snap = fx.svc.snapshot();
    assert_eq!(
        snap.accounts[0].state,
        AccountState::RateLimited { reset_at: reset }
    );
    assert_eq!(snap.sections[2].rows.len(), 1, "the last rows still show");
    assert_eq!(fx.gh().searches(), 2);

    // Ticks before the reset ask nothing, however often they come.
    for _ in 0..5 {
        assert_eq!(fx.tick().await, reset);
        assert_eq!(
            fx.svc.refresh(&RefreshParams::default()).await.accounts[0].state,
            AccountState::RateLimited { reset_at: reset }
        );
    }
    assert_eq!(fx.gh().searches(), 2, "no request until the reset");

    fx.clock.0.store(reset, Ordering::SeqCst);
    fx.svc.poll_due().await;
    assert_eq!(fx.gh().searches(), 3);
    assert_eq!(fx.svc.snapshot().accounts[0].state, AccountState::Ok);
}

#[tokio::test]
async fn a_low_quota_waits_for_the_reset_without_asking() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    let reset = T0 + 20 * MINUTE;
    fx.gh().state().rate = RateLimitState {
        graphql: Some(Quota {
            limit: 5000,
            remaining: 100,
            reset_at: reset,
        }),
        last_graphql_cost: Some(8),
        ..RateLimitState::default()
    };
    assert_eq!(fx.svc.poll_due().await, reset);
    assert_eq!(
        fx.gh().searches(),
        0,
        "a twentieth of the quota is kept back"
    );
    assert_eq!(
        fx.svc.snapshot().accounts[0].state,
        AccountState::RateLimited { reset_at: reset }
    );

    // A host's own backoff holds too.
    let until = reset + 2 * MINUTE;
    fx.gh().state().rate = RateLimitState {
        backoff_until: Some(until),
        ..RateLimitState::default()
    };
    fx.clock.0.store(reset, Ordering::SeqCst);
    assert_eq!(fx.svc.poll_due().await, until);
    assert_eq!(fx.gh().searches(), 0);
}

#[tokio::test]
async fn errors_that_pass_back_off() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    fx.gh().state().fail = Some(GitHostError::Server {
        host: "github.com".into(),
        status: 502,
    });
    assert_eq!(fx.svc.poll_due().await, T0 + MINUTE);
    assert!(matches!(
        fx.svc.snapshot().accounts[0].state,
        AccountState::Error { .. }
    ));
    fx.gh().state().fail = Some(GitHostError::Network {
        host: "github.com".into(),
        message: "down".into(),
    });
    let next = fx.tick().await;
    assert_eq!(next, fx.now() + 2 * MINUTE, "twice the interval");
    fx.clock.0.store(next, Ordering::SeqCst);
    fx.svc.poll_due().await;
    assert_eq!(fx.svc.snapshot().accounts[0].state, AccountState::Ok);
}

#[tokio::test]
async fn a_signed_out_account_is_listed_but_not_polled() {
    let tokens: Arc<dyn TokenSource> = Arc::new(
        StaticTokens::new()
            .with(GITHUB, "github.com", "https://api.github.com", "t")
            .signed_out(GITHUB, "ghe.example.com", "https://ghe.example.com/api/v3"),
    );
    let fx = Fixture::new(tokens, &["github.com", "ghe.example.com"]);
    fx.host("ghe.example.com").set(
        ChangeFilter::Authored,
        vec![pr_on("ghe.example.com", "x", 9, T0)],
    );
    fx.svc.poll_due().await;
    fx.tick().await;
    let snap = fx.svc.snapshot();
    let ghe = snap
        .accounts
        .iter()
        .find(|a| a.host == "ghe.example.com")
        .unwrap();
    assert_eq!(ghe.state, AccountState::SignedOut);
    assert_eq!(ghe.capabilities, None);
    assert_eq!(fx.host("ghe.example.com").searches(), 0);
    assert_eq!(
        fx.opened.load(Ordering::SeqCst),
        1,
        "only the signed-in host opens"
    );
    assert!(snap.sections.iter().all(|s| s.rows.is_empty()));
}

#[tokio::test]
async fn focus_polls_faster_while_a_client_is_attached() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    fx.svc.poll_due().await;
    fx.svc.focus(&FocusParams { focused: true });
    fx.advance(20_000);
    fx.svc.poll_due().await;
    assert_eq!(fx.gh().searches(), 2, "a third of the interval");
    fx.svc.focus(&FocusParams { focused: false });
    fx.advance(20_000);
    fx.svc.poll_due().await;
    assert_eq!(fx.gh().searches(), 2);
}

// ---- the store -------------------------------------------------------------------

#[tokio::test]
async fn the_snapshot_survives_a_restart() {
    let mut fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    let mut authored = pr(1, T0);
    authored.checks = Some(CheckState::Success);
    fx.gh().set(ChangeFilter::Authored, vec![authored]);
    fx.gh().set(ChangeFilter::Mentioned, vec![pr(2, T0)]);
    fx.svc.poll_due().await;
    let before = fx.svc.snapshot();

    fx.restart();
    // Shown at once, before any poll.
    let after = fx.svc.snapshot();
    assert_eq!(after.sections, before.sections);
    assert_eq!(after.accounts[0].refreshed_at, Some(T0));
    assert_eq!(fx.gh().searches(), 1);

    // The stored snapshot is the baseline: this is not a first sync, so
    // a change alerts, and nothing is unread that was read.
    fx.gh().update(1, |c| {
        c.checks = Some(CheckState::Failure);
        c.updated_at = T0 + 1;
    });
    fx.tick().await;
    assert_eq!(fx.active(notify::CI_FAILED).len(), 1);
    assert!(!row(&fx.svc.snapshot(), 2).unread);
    assert_eq!(
        fx.gh().state().details.len(),
        2,
        "details of the unchanged row were kept"
    );
    assert_eq!(fx.gh().state().details[1].len(), 1);
}

#[tokio::test]
async fn rows_are_deduplicated_across_sections() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    fx.gh().set(ChangeFilter::ReviewRequested, vec![pr(1, T0)]);
    fx.gh()
        .set(ChangeFilter::Mentioned, vec![pr(1, T0), pr(2, T0)]);
    fx.gh().set(ChangeFilter::Assigned, vec![pr(1, T0)]);
    fx.svc.poll_due().await;
    let snap = fx.svc.snapshot();
    let r = row(&snap, 1);
    assert_eq!(
        r.sections,
        [
            SectionKey::ReviewRequested,
            SectionKey::Assigned,
            SectionKey::Mentioned
        ]
    );
    for key in [
        SectionKey::ReviewRequested,
        SectionKey::Assigned,
        SectionKey::Mentioned,
    ] {
        assert_eq!(
            section(&snap, key)
                .rows
                .iter()
                .filter(|r| r.number == 1)
                .count(),
            1
        );
        assert_eq!(&section(&snap, key).rows[0], r, "the same row in each");
    }
    assert_eq!(
        fx.gh().state().details[0].len(),
        2,
        "one details slot per change request"
    );

    // A new change request in three sections is one alert.
    fx.gh().set(
        ChangeFilter::ReviewRequested,
        vec![pr(3, T0 + 1), pr(1, T0)],
    );
    fx.gh().set(
        ChangeFilter::Mentioned,
        vec![pr(3, T0 + 1), pr(1, T0), pr(2, T0)],
    );
    fx.gh()
        .set(ChangeFilter::Assigned, vec![pr(3, T0 + 1), pr(1, T0)]);
    fx.tick().await;
    assert_eq!(fx.alerts().len(), 1);
}

// ---- re-review ---------------------------------------------------------------------

fn reviewed_at(c: &mut ChangeRequest, commit: &str) {
    c.head_sha = "new-head".into();
    c.activity = Some(ChangeActivity {
        viewer_review: Some(coqo_githost::ViewerReview {
            state: coqo_githost::ReviewState::ChangesRequested,
            commit_sha: Some(commit.into()),
        }),
        ..ChangeActivity::default()
    });
}

#[tokio::test]
async fn a_reviewed_change_with_new_commits_needs_re_review() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    // 1: reviewed, then pushed to. 2: reviewed, unchanged since. 3: a
    // request still pending. All three come back from `reviewed-by:@me`.
    let mut pushed = pr(1, T0);
    reviewed_at(&mut pushed, "old-head");
    let mut unchanged = pr(2, T0);
    reviewed_at(&mut unchanged, "new-head");
    let asked = pr(3, T0);
    fx.gh().set(
        ChangeFilter::ReviewedByMe,
        vec![pushed, unchanged, asked.clone()],
    );
    fx.gh().set(ChangeFilter::ReviewRequested, vec![asked]);
    fx.svc.poll_due().await;
    let snap = fx.svc.snapshot();

    let rr = section(&snap, SectionKey::ReviewRequested);
    let numbers: Vec<u64> = rr.rows.iter().map(|r| r.number).collect();
    assert!(numbers.contains(&1), "reviewed, then pushed to: listed");
    assert!(!numbers.contains(&2), "reviewed, unchanged: not listed");
    assert_eq!(rr.total, 2);
    assert!(row(&snap, 1).re_review);
    assert!(!row(&snap, 3).re_review, "a plain request is not re-review");
    assert!(
        snap.sections
            .iter()
            .flat_map(|s| &s.rows)
            .all(|r| r.number != 2)
    );

    // Re-requested too: one row, still flagged.
    let mut again = pr(1, T0);
    reviewed_at(&mut again, "old-head");
    fx.gh()
        .set(ChangeFilter::ReviewRequested, vec![again.clone()]);
    fx.gh().set(ChangeFilter::ReviewedByMe, vec![again]);
    fx.tick().await;
    let snap = fx.svc.snapshot();
    assert_eq!(section(&snap, SectionKey::ReviewRequested).rows.len(), 1);
    assert!(row(&snap, 1).re_review);
}

// ---- unread ------------------------------------------------------------------------

#[tokio::test]
async fn unread_until_marked_read() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    fx.gh()
        .set(ChangeFilter::Authored, vec![pr(1, T0), pr(2, T0)]);
    fx.svc.poll_due().await;
    let snap = fx.svc.snapshot();
    assert!(!row(&snap, 1).unread, "the first sync is the baseline");

    fx.gh().update(1, |c| c.updated_at = T0 + 5);
    fx.gh().set(ChangeFilter::Mentioned, vec![pr(3, T0 + 5)]);
    fx.tick().await;
    let snap = fx.svc.snapshot();
    assert!(row(&snap, 1).unread, "changed since");
    assert!(!row(&snap, 2).unread);
    assert!(row(&snap, 3).unread, "new since");

    let feed = fx.svc.changes(None).unwrap();
    fx.svc
        .mark_read(&MarkReadParams {
            id: row(&snap, 1).id.clone(),
        })
        .unwrap();
    let mut events = feed.events;
    let event = events.next().await.unwrap().unwrap().event;
    assert!(!row(&event.snapshot, 1).unread);
    assert!(row(&event.snapshot, 3).unread);

    // Unknown ones are ignored.
    let mut unknown = row(&snap, 1).id.clone();
    unknown.number = 99;
    fx.svc.mark_read(&MarkReadParams { id: unknown }).unwrap();

    // Read marks are stored.
    let mut fx = fx;
    fx.restart();
    let snap = fx.svc.snapshot();
    assert!(!row(&snap, 1).unread);
    assert!(row(&snap, 3).unread);
}

// ---- alerts ----------------------------------------------------------------------------

fn author(c: &mut ChangeRequest, login: &str) {
    c.author = Some(Account {
        login: login.into(),
        kind: AccountKind::User,
    });
}

#[tokio::test]
async fn each_alert_fires_once_and_never_on_the_first_sync() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    let mut mine = pr(1, T0);
    author(&mut mine, "me");
    mine.checks = Some(CheckState::Failure);
    fx.gh().set(ChangeFilter::Authored, vec![mine.clone()]);
    fx.gh().set(ChangeFilter::ReviewRequested, vec![pr(2, T0)]);
    fx.svc.poll_due().await;
    assert!(
        fx.alerts().is_empty(),
        "nothing on the first sync: {:?}",
        fx.alerts()
    );

    // Review requested.
    fx.gh().set(
        ChangeFilter::ReviewRequested,
        vec![pr(3, T0 + 1), pr(2, T0)],
    );
    fx.tick().await;
    let rr = fx.active(notify::REVIEW_REQUESTED);
    assert_eq!(rr.len(), 1);
    assert_eq!(rr[0].kind, AlertKind::NeedsYou);
    assert!(rr[0].title.contains("acme/app#3"), "{}", rr[0].title);
    assert!(matches!(
        &rr[0].target,
        Some(AlertTarget::ChangeRequest { id }) if id.number == 3 && id.repo.provider == "github"
    ));
    fx.tick().await;
    assert_eq!(fx.alerts().len(), 1, "once");
    assert_eq!(fx.alerts()[0].seq, rr[0].seq, "not raised again");

    // CI turned failing on my change (it was failing, then passed).
    fx.gh().update(1, |c| c.checks = Some(CheckState::Success));
    fx.tick().await;
    assert!(fx.active(notify::CI_FAILED).is_empty());
    fx.gh().update(1, |c| {
        c.checks = Some(CheckState::Failure);
        c.check_counts = Some(CheckCounts {
            total: 4,
            passing: 3,
            failing: 1,
            pending: 0,
        });
    });
    fx.tick().await;
    let ci = fx.active(notify::CI_FAILED);
    assert_eq!(ci.len(), 1);
    assert_eq!(ci[0].kind, AlertKind::Error);
    assert_eq!(ci[0].body.as_deref(), Some("1 of 4 checks failing"));
    fx.tick().await;
    assert_eq!(fx.active(notify::CI_FAILED)[0].seq, ci[0].seq, "once");

    // A comment from someone else, then my own.
    fx.gh().update(1, |c| {
        c.activity = Some(ChangeActivity {
            comments: 1,
            last_commenter: Some(Account {
                login: "bob".into(),
                kind: AccountKind::User,
            }),
            ..ChangeActivity::default()
        });
    });
    fx.tick().await;
    let activity = fx.active(notify::ACTIVITY);
    assert_eq!(activity.len(), 1);
    assert_eq!(activity[0].body.as_deref(), Some("@bob commented"));
    fx.gh().update(1, |c| {
        c.activity = Some(ChangeActivity {
            comments: 2,
            last_commenter: Some(Account {
                login: "me".into(),
                kind: AccountKind::User,
            }),
            ..ChangeActivity::default()
        });
    });
    fx.tick().await;
    assert_eq!(
        fx.active(notify::ACTIVITY)[0].seq,
        activity[0].seq,
        "not for my own"
    );

    // Approved.
    fx.gh().update(1, |c| {
        let mut a = c.activity.clone().unwrap();
        a.reviews = 1;
        a.last_review = Some(ReviewBrief {
            author: Some(Account {
                login: "carol".into(),
                kind: AccountKind::User,
            }),
            state: ReviewState::Approved,
        });
        c.activity = Some(a);
        c.review_decision = Some(coqo_githost::ReviewDecision::Approved);
    });
    fx.tick().await;
    let verdict = fx.active(notify::VERDICT);
    assert_eq!(verdict.len(), 1);
    assert_eq!(verdict[0].kind, AlertKind::Done);
    assert!(
        verdict[0].title.starts_with("Approved"),
        "{}",
        verdict[0].title
    );
    assert_eq!(verdict[0].body.as_deref(), Some("by @carol"));
    fx.tick().await;
    assert_eq!(fx.active(notify::VERDICT)[0].seq, verdict[0].seq, "once");
    assert_eq!(
        fx.active(notify::ACTIVITY).len(),
        1,
        "a verdict is not also activity"
    );

    // Changes requested: a new occurrence of the verdict alert.
    fx.gh().update(1, |c| {
        let mut a = c.activity.clone().unwrap();
        a.reviews = 2;
        a.last_review = Some(ReviewBrief {
            author: Some(Account {
                login: "dave".into(),
                kind: AccountKind::User,
            }),
            state: ReviewState::ChangesRequested,
        });
        c.activity = Some(a);
        c.review_decision = Some(coqo_githost::ReviewDecision::ChangesRequested);
    });
    fx.tick().await;
    let verdict = fx.active(notify::VERDICT);
    assert_eq!(verdict.len(), 1);
    assert_eq!(verdict[0].kind, AlertKind::NeedsYou);
    assert!(!verdict[0].read);

    // Leaving the review-requested section resolves its alert; CI passing
    // resolves its.
    fx.gh().set(ChangeFilter::ReviewRequested, vec![pr(2, T0)]);
    fx.gh().update(1, |c| c.checks = Some(CheckState::Pending));
    fx.tick().await;
    assert!(fx.active(notify::REVIEW_REQUESTED).is_empty());
    assert!(fx.active(notify::CI_FAILED).is_empty());
}

// ---- local mapping -------------------------------------------------------------------

pub(crate) fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo_at(dir: &Path, remote: &str) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["remote", "add", "origin", remote]);
    git(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    );
}

#[test]
fn remotes_from_a_git_config() {
    let config = "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:acme/app.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n# a comment\n[remote \"up\"]\n\turl = \"https://github.com/up/app\"\n\tpushurl = ssh://git@ghe.example.com:2222/acme/app.git\n[branch \"main\"]\n\turl = nope\n";
    assert_eq!(
        local::remote_urls(config),
        [
            "git@github.com:acme/app.git",
            "https://github.com/up/app",
            "ssh://git@ghe.example.com:2222/acme/app.git"
        ]
    );
}

#[tokio::test]
async fn rows_map_to_projects_and_worktrees() {
    let tmp = TempDir::new().unwrap();
    let code = tmp.path().join("code").canonicalize_or_create();
    // A clone over ssh of a repository the PR's clone URLs name over https.
    let app = code.join("app");
    repo_at(&app, "git@github.com:acme/app.git");
    // A clone over https, and a worktree of it on a PR's branch.
    let svc_repo = code.join("svc");
    repo_at(&svc_repo, "https://github.com/Acme/Svc");
    let feature = code.join("svc-feature");
    git(
        &svc_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            feature.to_str().unwrap(),
        ],
    );
    let other = code.join("svc-other");
    git(
        &svc_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "other",
            other.to_str().unwrap(),
        ],
    );

    let workspaces =
        Arc::new(WorkspaceService::open(DataDirs::at(tmp.path().join("data"))).unwrap());
    let open = |path: &Path| {
        let ws = Arc::clone(&workspaces);
        let path = path.to_str().unwrap().to_owned();
        async move {
            ws.open_workspace(OpenParams {
                path: Some(path),
                ..OpenParams::default()
            })
            .await
            .unwrap()
        }
    };
    let app_ws = open(&app).await;
    let svc_ws = open(&svc_repo).await;

    let fx = Fixture::build(
        tmp,
        tokens(&["github.com"]),
        &["github.com"],
        Some(Arc::clone(&workspaces)),
    );
    fx.gh().set(
        ChangeFilter::Authored,
        vec![
            pr_on("github.com", "app", 1, T0),
            pr_on("github.com", "svc", 2, T0),
            pr_on("github.com", "elsewhere", 3, T0),
        ],
    );
    fx.gh().state().head_refs.insert(
        ChangeRef::new(repo("github.com", "svc"), 2),
        "feature".into(),
    );
    fx.svc.refresh(&RefreshParams::default()).await;
    let snap = fx.svc.snapshot();

    // Not cloned.
    assert_eq!(row(&snap, 3).local, None);
    // Cloned (ssh remote, https clone URL): the project, no worktree on
    // its head branch.
    let app_local = row(&snap, 1).local.clone().unwrap();
    assert_eq!(app_local.projects.len(), 1);
    assert_eq!(app_local.projects[0].workspace, app_ws.id);
    assert_eq!(app_local.projects[0].root, app_ws.roots[0].id);
    assert_eq!(app_local.worktree, None);
    // A worktree on the head branch, not opened in Coqo yet.
    let svc_local = row(&snap, 2).local.clone().unwrap();
    assert_eq!(svc_local.projects[0].workspace, svc_ws.id);
    let wt = svc_local.worktree.unwrap();
    assert_eq!(wt.branch, "feature");
    assert_eq!(Path::new(&wt.path), feature.canonicalize().unwrap());
    assert_eq!(wt.workspace, None);

    // Opening the worktree as a workspace maps it there, at once.
    let feature_ws = open(&feature).await;
    fx.svc.refresh_local().await;
    let snap = fx.svc.snapshot();
    let svc_local = row(&snap, 2).local.clone().unwrap();
    assert_eq!(
        svc_local.worktree.unwrap().workspace,
        Some(feature_ws.id.clone())
    );
    assert_eq!(
        svc_local.projects[0].workspace, svc_ws.id,
        "the main worktree's workspace first"
    );
    assert!(
        svc_local
            .projects
            .iter()
            .any(|p| p.workspace == feature_ws.id)
    );

    // A branch switched outside Coqo shows on the next rebuild.
    git(&feature, &["switch", "-q", "-c", "elsewhere"]);
    fx.svc.refresh_local().await;
    assert_eq!(
        row(&fx.svc.snapshot(), 2).local.clone().unwrap().worktree,
        None
    );
}

trait CanonicalOrCreate {
    fn canonicalize_or_create(self) -> PathBuf;
}

impl CanonicalOrCreate for PathBuf {
    fn canonicalize_or_create(self) -> PathBuf {
        std::fs::create_dir_all(&self).unwrap();
        self.canonicalize().unwrap()
    }
}

// ---- routes ------------------------------------------------------------------------------

#[tokio::test]
async fn routes_serve_the_inbox() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    fx.gh().set(ChangeFilter::ReviewRequested, vec![pr(1, T0)]);
    let auth = Auth::generate().unwrap();
    let mut config = ServerConfig::new("coqod", "test");
    config.authenticator = Some(Arc::new(auth.clone()));
    let server = Server::new(register(Router::new(), Arc::clone(&fx.svc)), config);
    let (client_io, server_io) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move { server.serve(server_io).await });
    let mut cc = ClientConfig::new("test", "test");
    cc.token = Some(auth.daemon_token());
    let client: Client = Client::connect(client_io, cc).await.unwrap().0;

    let empty = client.request::<im::Get>(()).await.unwrap();
    assert!(empty.sections.iter().all(|s| s.rows.is_empty()));
    let mut changes = client.subscribe::<im::Changes>((), None).await.unwrap();

    let snap = client
        .request::<im::Refresh>(RefreshParams::default())
        .await
        .unwrap();
    assert_eq!(snap.sections[0].rows[0].number, 1);
    assert_eq!(snap.sections[0].rows[0].checks.state, ChecksState::Passing);
    let event = changes.next().await.unwrap().unwrap();
    assert_eq!(event.event.snapshot, snap);

    client
        .request::<im::Focus>(FocusParams { focused: true })
        .await
        .unwrap();
    client
        .request::<im::MarkRead>(MarkReadParams {
            id: snap.sections[0].rows[0].id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        client.request::<im::Get>(()).await.unwrap(),
        snap,
        "already read"
    );
}

/// The reviewed changes are a request of their own: when it fails, the
/// sections still show, and the rows that needed another review stay.
#[tokio::test]
async fn a_failed_reviewed_search_keeps_the_sections_and_the_last_re_review_rows() {
    let fx = Fixture::new(tokens(&["github.com"]), &["github.com"]);
    let mut pushed = pr(1, T0);
    reviewed_at(&mut pushed, "old-head");
    fx.gh().set(ChangeFilter::ReviewedByMe, vec![pushed]);
    fx.gh().set(ChangeFilter::Authored, vec![pr(2, T0)]);
    fx.svc.poll_due().await;
    {
        let host = fx.gh();
        let s = host.state();
        assert_eq!(s.searches, [4], "the sections' request holds only them");
        assert_eq!(s.reviewed_searches, 1);
    }
    assert!(row(&fx.svc.snapshot(), 1).re_review);

    fx.gh().state().fail_reviewed = Some(GitHostError::Server {
        host: "github.com".into(),
        status: 502,
    });
    fx.tick().await;
    let snap = fx.svc.snapshot();
    assert_eq!(fx.gh().state().reviewed_searches, 2);
    assert_eq!(section(&snap, SectionKey::Authored).rows.len(), 1);
    assert!(row(&snap, 1).re_review, "kept from the last poll");
    assert!(
        snap.accounts.iter().all(|a| a.state == AccountState::Ok),
        "the inbox itself did not fail"
    );
}
