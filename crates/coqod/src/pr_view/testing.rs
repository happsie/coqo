// SPDX-License-Identifier: Apache-2.0

//! A scripted [`GitHost`] for tests of the PR view (the daemon's routes and
//! the UI against an in-process daemon): change requests, files, file
//! contents, threads, reviews, checks and a conversation set up front, and
//! a log of every call. No network.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use coqo_githost::{
    Account, AccountKind, Capabilities, ChangeDetails, ChangeRef, ChangeRequest, ChangeSearch,
    ChangeState, ChangedFile, Checks, CloneUrls, Comment, CommentId, Cursor, GitHost, GitHostError,
    MergeState, Mergeable, NewThread, Page, Provider, ProviderKind, RateLimitState, RepoRef,
    Review, ReviewId, ReviewThread, ThreadComment, ThreadId, TimelineItem, Verdict,
};
use futures_util::future::BoxFuture;

/// One call the host received, for asserting what was fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// `change_details` of these.
    Details(Vec<ChangeRef>),
    /// `merge_base(base, head)`.
    MergeBase(String, String),
    /// `files`.
    Files,
    /// `file_at(path, sha)`.
    FileAt(String, String),
    /// `threads`.
    Threads,
    /// `reviews`.
    Reviews,
    /// `checks`.
    Checks,
    /// `conversation`.
    Conversation,
    /// Any write or search: the PR view must make none.
    Other(&'static str),
}

/// What the mock answers with.
#[derive(Debug, Default)]
pub struct Script {
    /// Details by change request.
    pub details: Vec<ChangeDetails>,
    /// The merge base it answers.
    pub merge_base: String,
    /// Files per change request number.
    pub files: HashMap<u64, Vec<ChangedFile>>,
    /// Page size of `files` (default 100).
    pub files_page: Option<usize>,
    /// Contents by `(path, sha)`.
    pub contents: HashMap<(String, String), Vec<u8>>,
    /// Threads per change request number.
    pub threads: HashMap<u64, Vec<ReviewThread>>,
    /// Reviews per change request number.
    pub reviews: HashMap<u64, Vec<Review>>,
    /// Checks per change request number.
    pub checks: HashMap<u64, Checks>,
    /// Conversation per change request number.
    pub conversation: HashMap<u64, Vec<TimelineItem>>,
    /// Every call fails with this, while set.
    pub fail: Option<GitHostError>,
}

/// The scripted host. See the module docs.
#[derive(Debug)]
pub struct MockHost {
    provider: Provider,
    script: Mutex<Script>,
    calls: Mutex<Vec<Call>>,
}

impl MockHost {
    /// A GitHub host named `host`.
    pub fn new(host: &str) -> Arc<Self> {
        Arc::new(Self {
            provider: Provider {
                kind: ProviderKind::Github,
                host: host.into(),
                web_url: format!("https://{host}"),
            },
            script: Mutex::new(Script::default()),
            calls: Mutex::new(Vec::new()),
        })
    }

    /// What it answers with.
    pub fn script(&self) -> MutexGuard<'_, Script> {
        self.script.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every call so far.
    pub fn calls(&self) -> Vec<Call> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The `file_at` calls so far, as `(path, sha)`.
    pub fn file_reads(&self) -> Vec<(String, String)> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::FileAt(p, s) => Some((p, s)),
                _ => None,
            })
            .collect()
    }

    fn log(&self, call: Call) -> Result<(), GitHostError> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
        match &self.script().fail {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }

    fn ready<'a, T: Send + 'a>(
        r: coqo_githost::Result<T>,
    ) -> BoxFuture<'a, coqo_githost::Result<T>> {
        Box::pin(async move { r })
    }

    fn other<'a, T: Send + 'a>(
        &self,
        what: &'static str,
    ) -> BoxFuture<'a, coqo_githost::Result<T>> {
        let r = self.log(Call::Other(what)).and_then(|()| {
            Err(GitHostError::Unsupported {
                provider: "mock".into(),
                what: what.into(),
            })
        });
        Self::ready(r)
    }
}

fn page<T: Clone>(all: &[T], after: Option<&Cursor>, size: usize) -> Page<T> {
    let start: usize = after.map_or(0, |c| c.as_str().parse().unwrap_or(0));
    let items: Vec<T> = all.iter().skip(start).take(size).cloned().collect();
    let end = start + items.len();
    Page {
        next: (end < all.len()).then(|| Cursor(end.to_string())),
        total: Some(all.len() as u64),
        items,
    }
}

/// A user account.
pub fn user(login: &str) -> Account {
    Account {
        login: login.into(),
        kind: AccountKind::User,
    }
}

/// An open change request's details, on `repo`, with sensible defaults.
pub fn details(repo: &RepoRef, number: u64, title: &str) -> ChangeDetails {
    ChangeDetails {
        summary: ChangeRequest {
            id: ChangeRef::new(repo.clone(), number),
            title: title.into(),
            url: format!(
                "https://{}/{}/{}/pull/{number}",
                repo.host, repo.owner, repo.name
            ),
            state: ChangeState::Open,
            draft: false,
            author: Some(user("jonas-b")),
            created_at: 1_795_900_000_000,
            updated_at: 1_795_940_000_000,
            additions: 0,
            deletions: 0,
            changed_files: 0,
            head_sha: "head0000".into(),
            review_decision: None,
            checks: None,
            check_counts: None,
            activity: None,
            review_requests: Vec::new(),
            clone_urls: CloneUrls::default(),
            provider_data: serde_json::Value::Null,
        },
        body: String::new(),
        base_ref: "main".into(),
        head_ref: "feature/volume-discount".into(),
        base_sha: "base0000".into(),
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
        }
    }

    fn rate_limit(&self) -> RateLimitState {
        RateLimitState::default()
    }

    /// GitHub's head ref, so `prs/checkout` can fetch from a local bare
    /// repository standing in for the host (#109's tests).
    fn head_refspec(&self, change: &ChangeRef) -> Option<String> {
        Some(format!("refs/pull/{}/head", change.number))
    }

    fn viewer(&self) -> BoxFuture<'_, coqo_githost::Result<Account>> {
        Self::ready(Ok(user("me")))
    }

    fn search_changes<'a>(
        &'a self,
        searches: &'a [ChangeSearch],
    ) -> BoxFuture<'a, coqo_githost::Result<Vec<Page<ChangeRequest>>>> {
        // The inbox's poller may search; answer empty pages.
        let pages = searches
            .iter()
            .map(|_| Page {
                items: Vec::new(),
                next: None,
                total: Some(0),
            })
            .collect();
        Self::ready(Ok(pages))
    }

    fn change_details<'a>(
        &'a self,
        changes: &'a [ChangeRef],
    ) -> BoxFuture<'a, coqo_githost::Result<Vec<coqo_githost::Result<ChangeDetails>>>> {
        let r = self.log(Call::Details(changes.to_vec())).map(|()| {
            let s = self.script();
            changes
                .iter()
                .map(|c| {
                    s.details
                        .iter()
                        .find(|d| d.summary.id == *c)
                        .cloned()
                        .ok_or_else(|| GitHostError::NotFound {
                            what: c.to_string(),
                        })
                })
                .collect()
        });
        Self::ready(r)
    }

    fn merge_base<'a>(
        &'a self,
        _: &'a RepoRef,
        base_sha: &'a str,
        head_sha: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<String>> {
        let r = self
            .log(Call::MergeBase(base_sha.into(), head_sha.into()))
            .map(|()| self.script().merge_base.clone());
        Self::ready(r)
    }

    fn files<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<ChangedFile>>> {
        let r = self.log(Call::Files).map(|()| {
            let s = self.script();
            let all = s.files.get(&change.number).cloned().unwrap_or_default();
            page(&all, after, s.files_page.unwrap_or(100))
        });
        Self::ready(r)
    }

    fn file_at<'a>(
        &'a self,
        _: &'a RepoRef,
        path: &'a str,
        sha: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<Option<Vec<u8>>>> {
        let r = self.log(Call::FileAt(path.into(), sha.into())).map(|()| {
            self.script()
                .contents
                .get(&(path.into(), sha.into()))
                .cloned()
        });
        Self::ready(r)
    }

    fn threads<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<ReviewThread>>> {
        let r = self.log(Call::Threads).map(|()| {
            let all = self
                .script()
                .threads
                .get(&change.number)
                .cloned()
                .unwrap_or_default();
            page(&all, after, 100)
        });
        Self::ready(r)
    }

    fn reviews<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<Review>>> {
        let r = self.log(Call::Reviews).map(|()| {
            let all = self
                .script()
                .reviews
                .get(&change.number)
                .cloned()
                .unwrap_or_default();
            page(&all, after, 100)
        });
        Self::ready(r)
    }

    fn checks<'a>(
        &'a self,
        change: &'a ChangeRef,
        _: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Checks>> {
        let r = self.log(Call::Checks).map(|()| {
            self.script()
                .checks
                .get(&change.number)
                .cloned()
                .unwrap_or_else(|| Checks {
                    head_sha: String::new(),
                    state: None,
                    checks: Page {
                        items: Vec::new(),
                        next: None,
                        total: Some(0),
                    },
                })
        });
        Self::ready(r)
    }

    fn conversation<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<TimelineItem>>> {
        let r = self.log(Call::Conversation).map(|()| {
            let all = self
                .script()
                .conversation
                .get(&change.number)
                .cloned()
                .unwrap_or_default();
            page(&all, after, 100)
        });
        Self::ready(r)
    }

    fn pending_review<'a>(
        &'a self,
        _: &'a ChangeRef,
    ) -> BoxFuture<'a, coqo_githost::Result<Option<Review>>> {
        self.other("pending_review")
    }

    fn start_review<'a>(
        &'a self,
        _: &'a ChangeRef,
        _: Option<&'a str>,
    ) -> BoxFuture<'a, coqo_githost::Result<Review>> {
        self.other("start_review")
    }

    fn add_thread<'a>(
        &'a self,
        _: &'a ReviewId,
        _: &'a NewThread,
    ) -> BoxFuture<'a, coqo_githost::Result<ReviewThread>> {
        self.other("add_thread")
    }

    fn reply<'a>(
        &'a self,
        _: &'a ThreadId,
        _: Option<&'a ReviewId>,
        _: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<ThreadComment>> {
        self.other("reply")
    }

    fn edit_review_comment<'a>(
        &'a self,
        _: &'a CommentId,
        _: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<ThreadComment>> {
        self.other("edit_review_comment")
    }

    fn delete_review_comment<'a>(
        &'a self,
        _: &'a CommentId,
    ) -> BoxFuture<'a, coqo_githost::Result<()>> {
        self.other("delete_review_comment")
    }

    fn set_thread_resolved<'a>(
        &'a self,
        _: &'a ThreadId,
        _: bool,
    ) -> BoxFuture<'a, coqo_githost::Result<()>> {
        self.other("set_thread_resolved")
    }

    fn submit_review<'a>(
        &'a self,
        _: &'a ReviewId,
        _: Verdict,
        _: Option<&'a str>,
    ) -> BoxFuture<'a, coqo_githost::Result<Review>> {
        self.other("submit_review")
    }

    fn discard_review<'a>(&'a self, _: &'a ReviewId) -> BoxFuture<'a, coqo_githost::Result<()>> {
        self.other("discard_review")
    }

    fn post_comment<'a>(
        &'a self,
        _: &'a ChangeRef,
        _: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<Comment>> {
        self.other("post_comment")
    }

    fn edit_comment<'a>(
        &'a self,
        _: &'a CommentId,
        _: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<Comment>> {
        self.other("edit_comment")
    }
}
