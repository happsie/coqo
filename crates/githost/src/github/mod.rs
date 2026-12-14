// SPDX-License-Identifier: Apache-2.0

//! The GitHub implementation of [`GitHost`]: github.com and GitHub
//! Enterprise Server (ADR 0039).
//!
//! - **GraphQL** (hand-written documents in [`queries`]) for everything
//!   it does in one round trip: the inbox's searches (aliased, so all
//!   sections are one request), details of many change requests at once,
//!   threads, reviews, checks, the conversation, and every write.
//! - **REST** where GraphQL has no answer: a change request's files with
//!   their patches, a raw file at a commit, and the merge base. These are
//!   conditional `GET`s (ETags), and a `304` costs no rate limit.
//! - Endpoints: `https://api.github.com/graphql` and
//!   `https://api.github.com` for github.com; `https://<host>/api/graphql`
//!   and `https://<host>/api/v3` for Enterprise ([`GitHubConfig`]).
//!
//! `provider_data` keys: `node_id` (the pull request's GraphQL id) on
//! [`ChangeRequest`] and [`ChangeDetails`], plus `is_cross_repository` on
//! [`ChangeDetails`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::model::*;
use crate::{GitHost, GitHostError, Result, TokenSource};

mod queries;
mod raw;
mod search;
mod transport;

pub use search::{RepoHit, RepoSearchPage, SEARCH_PAGE_SIZE, SEARCH_TEXT_LIMIT};

#[cfg(test)]
mod tests;

use transport::{Clock, GraphqlResponse, Transport};

/// Change requests per details request: aliases in one GraphQL document.
const DETAILS_BATCH: usize = 20;
/// Searches per GraphQL document.
const SEARCH_BATCH: usize = 10;
/// Items per page of the PR view's lists (threads, reviews, checks, the
/// conversation), unless the host fails on that many.
const LIST_PAGE: u32 = 50;
/// The smallest page [`GitHub::shrinking`] asks for.
const MIN_PAGE: u32 = 10;

/// Where a GitHub host's APIs are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubConfig {
    /// The host name the user knows (`github.com`, `ghe.example.com`):
    /// what tokens are asked for and [`RepoRef::host`] says.
    pub host: String,
    /// The GraphQL endpoint.
    pub graphql_url: String,
    /// The REST API's base, without a trailing slash.
    pub rest_url: String,
    /// The web UI's base.
    pub web_url: String,
}

impl GitHubConfig {
    /// The endpoints of `host`: github.com's API host, or an Enterprise
    /// Server's `/api/graphql` and `/api/v3`.
    pub fn for_host(host: &str) -> Self {
        let host = host.trim().trim_end_matches('/').to_ascii_lowercase();
        if host == "github.com" || host == "api.github.com" {
            return Self {
                host: "github.com".into(),
                graphql_url: "https://api.github.com/graphql".into(),
                rest_url: "https://api.github.com".into(),
                web_url: "https://github.com".into(),
            };
        }
        Self::enterprise(&host, &format!("https://{host}"))
    }

    /// The endpoints auth (#102) knows for a host: its REST base
    /// (`api_url`), GraphQL beside it.
    pub fn from_host_info(info: &crate::HostInfo) -> Self {
        let api = info.api_url.trim_end_matches('/');
        let graphql_url = match api.strip_suffix("/v3") {
            Some(base) => format!("{base}/graphql"),
            None => format!("{api}/graphql"),
        };
        Self {
            host: info.host.clone(),
            graphql_url,
            rest_url: api.to_owned(),
            web_url: info.web_url.trim_end_matches('/').to_owned(),
        }
    }

    /// An Enterprise Server called `host`, served at `base` (normally
    /// `https://<host>`).
    pub fn enterprise(host: &str, base: &str) -> Self {
        let base = base.trim_end_matches('/');
        Self {
            host: host.to_owned(),
            graphql_url: format!("{base}/api/graphql"),
            rest_url: format!("{base}/api/v3"),
            web_url: base.to_owned(),
        }
    }
}

/// [`GitHost`] for one GitHub host and account. Cheap to share behind an
/// `Arc`; every method takes `&self`.
#[derive(Debug)]
pub struct GitHub {
    provider: Provider,
    config: GitHubConfig,
    http: Transport,
    /// Pull request node ids, learnt from searches and details.
    node_ids: Mutex<HashMap<ChangeRef, String>>,
    /// Merge bases: `(repo, base, head)` → sha. Commits never change.
    merge_bases: Mutex<HashMap<(RepoRef, String, String), String>>,
    viewer: Mutex<Option<Account>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Percent-encode one URL path segment.
fn segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A repository path, each segment encoded.
fn path_segments(path: &str) -> String {
    path.split('/').map(segment).collect::<Vec<_>>().join("/")
}

impl GitHub {
    /// A client for `config`'s host, with tokens from `tokens`.
    /// `user_agent` names Coqo and its version (`coqo/0.1.1`).
    pub fn new(
        config: GitHubConfig,
        tokens: Arc<dyn TokenSource>,
        user_agent: &str,
    ) -> Result<Self> {
        Self::build(
            config,
            tokens,
            user_agent,
            false,
            Arc::new(crate::time::now_ms),
        )
    }

    /// [`new`](Self::new), but plain `http` is allowed too: for a fake
    /// GitHub on a loopback address in tests. Only an address of this
    /// machine is reachable that way, so a token never leaves it.
    pub fn new_loopback_http(
        config: GitHubConfig,
        tokens: Arc<dyn TokenSource>,
        user_agent: &str,
    ) -> Result<Self> {
        Self::build(
            config,
            tokens,
            user_agent,
            true,
            Arc::new(crate::time::now_ms),
        )
    }

    fn build(
        config: GitHubConfig,
        tokens: Arc<dyn TokenSource>,
        user_agent: &str,
        allow_http: bool,
        clock: Clock,
    ) -> Result<Self> {
        let http = Transport::new(&config.host, tokens, user_agent, allow_http, clock)?;
        Ok(Self {
            provider: Provider {
                kind: ProviderKind::Github,
                host: config.host.clone(),
                web_url: config.web_url.clone(),
            },
            config,
            http,
            node_ids: Mutex::default(),
            merge_bases: Mutex::default(),
            viewer: Mutex::default(),
        })
    }

    /// Shorten the wait before a read is sent again.
    #[cfg(test)]
    fn set_retry_backoff(&mut self, wait: std::time::Duration) {
        self.http.set_retry_backoff(wait);
    }

    /// Ask for a page of `first` items, and for half as many (down to
    /// [`MIN_PAGE`]) while the host fails with a 5xx. GitHub answers a
    /// query it cannot finish in time with a 502, and a smaller page is a
    /// cheaper query; the caller follows the page's `next` for the rest.
    async fn shrinking<T, F, Fut>(&self, what: &str, first: u32, mut ask: F) -> Result<T>
    where
        F: FnMut(u32) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let mut first = first;
        loop {
            match ask(first).await {
                Err(GitHostError::Server { status, .. }) if first > MIN_PAGE => {
                    let smaller = (first / 2).max(MIN_PAGE);
                    tracing::info!(
                        host = %self.host(),
                        what,
                        status,
                        first,
                        smaller,
                        "GitHub failed on a page; asking for a smaller one"
                    );
                    first = smaller;
                }
                result => return result,
            }
        }
    }

    /// One search, its page halved while GitHub fails on it.
    async fn search_one(&self, search: &ChangeSearch) -> Result<Vec<Page<ChangeRequest>>> {
        let first = search.first.clamp(1, ChangeSearch::MAX_PAGE);
        self.shrinking("SearchChanges", first, |first| {
            let one = ChangeSearch {
                first,
                ..search.clone()
            };
            async move { self.search_batch(std::slice::from_ref(&one)).await }
        })
        .await
    }

    /// Up to [`SEARCH_BATCH`] searches in one GraphQL document.
    async fn search_batch(&self, chunk: &[ChangeSearch]) -> Result<Vec<Page<ChangeRequest>>> {
        let mut pages = Vec::with_capacity(chunk.len());
        let mut vars = serde_json::Map::new();
        for (i, s) in chunk.iter().enumerate() {
            vars.insert(format!("q{i}"), json!(queries::search_string(&s.query)));
            vars.insert(
                format!("f{i}"),
                json!(s.first.clamp(1, ChangeSearch::MAX_PAGE)),
            );
            vars.insert(format!("a{i}"), json!(s.after.as_ref().map(|c| &c.0)));
        }
        let response = self
            .graphql(
                "SearchChanges",
                &queries::search(
                    chunk.len(),
                    chunk
                        .iter()
                        .any(|s| s.query.filter == ChangeFilter::ReviewedByMe),
                ),
                Value::Object(vars),
            )
            .await?;
        for i in 0..chunk.len() {
            let alias = format!("s{i}");
            let Some(result) = response.data.get(&alias).filter(|v| !v.is_null()) else {
                let message = response
                    .error_at(&alias)
                    .map_or_else(|| "no result".to_owned(), |e| e.message.clone());
                return Err(GitHostError::Rejected { message });
            };
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Search {
                issue_count: u64,
                page_info: raw::PageInfo,
                #[serde(default)]
                nodes: Vec<Option<Value>>,
            }
            let search: Search = self.decode("SearchChanges", result.clone())?;
            let mut items = Vec::new();
            for node in search.nodes.into_iter().flatten() {
                // Issues are filtered out by `is:pr`; skip anything else.
                if node.get("__typename").and_then(Value::as_str) != Some("PullRequest") {
                    continue;
                }
                let summary: raw::RawSummary = self.decode("SearchChanges", node)?;
                let change = summary.into_model(self.host());
                self.remember(&change);
                items.push(change);
            }
            pages.push(Page {
                items,
                next: search.page_info.next(),
                total: Some(search.issue_count),
            });
        }
        Ok(pages)
    }

    /// The endpoints in use.
    pub fn config(&self) -> &GitHubConfig {
        &self.config
    }

    fn host(&self) -> &str {
        &self.config.host
    }

    fn protocol(&self, message: impl std::fmt::Display) -> GitHostError {
        GitHostError::Protocol {
            host: self.host().to_owned(),
            message: message.to_string(),
        }
    }

    /// A repository of this host, or `NotFound`.
    fn own_repo(&self, repo: &RepoRef) -> Result<()> {
        if repo.provider == ProviderKind::Github && repo.host.eq_ignore_ascii_case(self.host()) {
            Ok(())
        } else {
            Err(GitHostError::NotFound {
                what: format!("{repo} on {} {}", repo.provider, repo.host),
            })
        }
    }

    fn decode<T: DeserializeOwned>(&self, what: &str, v: Value) -> Result<T> {
        serde_json::from_value(v).map_err(|e| self.protocol(format!("{what}: {e}")))
    }

    async fn graphql(
        &self,
        operation: &str,
        query: &str,
        variables: Value,
    ) -> Result<GraphqlResponse> {
        self.http
            .graphql(&self.config.graphql_url, operation, query, variables)
            .await
    }

    /// Run a query on one change request and return its `pullRequest`.
    async fn on_change(
        &self,
        change: &ChangeRef,
        operation: &str,
        query: &str,
        mut variables: Value,
    ) -> Result<Value> {
        self.own_repo(&change.repo)?;
        variables["owner"] = json!(change.repo.owner);
        variables["name"] = json!(change.repo.name);
        variables["number"] = json!(change.number);
        let response = self.graphql(operation, query, variables).await?;
        let pr = response
            .data
            .get("repository")
            .and_then(|r| r.get("pullRequest"))
            .cloned()
            .unwrap_or(Value::Null);
        if pr.is_null() {
            return Err(GitHostError::NotFound {
                what: change.to_string(),
            });
        }
        Ok(pr)
    }

    /// A pull request's node id, for the writes that take one.
    async fn node_id(&self, change: &ChangeRef) -> Result<String> {
        if let Some(id) = lock(&self.node_ids).get(change) {
            return Ok(id.clone());
        }
        let pr = self
            .on_change(change, "ChangeId", &queries::change_id(), json!({}))
            .await?;
        let id: raw::Id = self.decode("ChangeId", pr)?;
        lock(&self.node_ids).insert(change.clone(), id.id.clone());
        Ok(id.id)
    }

    fn remember(&self, change: &ChangeRequest) {
        if let Some(id) = change.provider_data.get("node_id").and_then(Value::as_str) {
            lock(&self.node_ids).insert(change.id.clone(), id.to_owned());
        }
    }

    /// Run a mutation and return `data.<field>`.
    async fn mutate(
        &self,
        operation: &str,
        query: &str,
        variables: Value,
        field: &str,
    ) -> Result<Value> {
        let response = self.graphql(operation, query, variables).await?;
        if let Some(e) = response.errors.first() {
            return Err(match e.kind.as_deref() {
                Some("NOT_FOUND") => GitHostError::NotFound {
                    what: e.message.clone(),
                },
                Some("FORBIDDEN") => GitHostError::Forbidden {
                    message: e.message.clone(),
                },
                _ => GitHostError::Rejected {
                    message: e.message.clone(),
                },
            });
        }
        response
            .data
            .get(field)
            .cloned()
            .filter(|v| !v.is_null())
            .ok_or_else(|| self.protocol(format!("{operation}: no {field}")))
    }

    fn rest(&self, path: &str) -> String {
        format!("{}{path}", self.config.rest_url)
    }
}

/// The page number in a REST cursor (`"2"`); the first page is 1.
fn page_number(after: Option<&Cursor>) -> u32 {
    after
        .and_then(|c| c.0.parse().ok())
        .filter(|&p| p >= 1)
        .unwrap_or(1)
}

/// Whether a `Link` header has `rel="next"`.
fn has_next(link: Option<&str>) -> bool {
    link.is_some_and(|l| {
        l.split(',')
            .any(|part| part.split(';').skip(1).any(|p| p.trim() == "rel=\"next\""))
    })
}

impl GitHost for GitHub {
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
        let repo = &change.repo;
        (repo.provider == self.provider.kind && repo.host.eq_ignore_ascii_case(&self.provider.host))
            .then(|| format!("refs/pull/{}/head", change.number))
    }

    fn rate_limit(&self) -> RateLimitState {
        self.http.rate_limit()
    }

    fn viewer(&self) -> BoxFuture<'_, Result<Account>> {
        Box::pin(async move {
            if let Some(v) = lock(&self.viewer).clone() {
                return Ok(v);
            }
            let response = self
                .graphql("Viewer", &queries::viewer(), json!({}))
                .await?;
            let actor: raw::RawActor = self.decode(
                "Viewer",
                response.data.get("viewer").cloned().unwrap_or_default(),
            )?;
            let account = raw::account(Some(actor)).ok_or_else(|| self.protocol("no viewer"))?;
            *lock(&self.viewer) = Some(account.clone());
            Ok(account)
        })
    }

    fn search_changes<'a>(
        &'a self,
        searches: &'a [ChangeSearch],
    ) -> BoxFuture<'a, Result<Vec<Page<ChangeRequest>>>> {
        Box::pin(async move {
            for s in searches {
                if let Some(repo) = &s.query.repo {
                    self.own_repo(repo)?;
                }
            }
            let mut pages = Vec::with_capacity(searches.len());
            for chunk in searches.chunks(SEARCH_BATCH) {
                if let [one] = chunk {
                    pages.extend(self.search_one(one).await?);
                    continue;
                }
                match self.search_batch(chunk).await {
                    Err(GitHostError::Server { status, .. }) => {
                        // Too much for one query: one search a request.
                        tracing::info!(
                            host = %self.host(),
                            status,
                            searches = chunk.len(),
                            "GitHub failed on the searches together; asking one at a time"
                        );
                        for s in chunk {
                            pages.extend(self.search_one(s).await?);
                        }
                    }
                    result => pages.extend(result?),
                }
            }
            Ok(pages)
        })
    }

    fn change_details<'a>(
        &'a self,
        changes: &'a [ChangeRef],
    ) -> BoxFuture<'a, Result<Vec<Result<ChangeDetails>>>> {
        Box::pin(async move {
            let mut out: Vec<Result<ChangeDetails>> = Vec::with_capacity(changes.len());
            for chunk in changes.chunks(DETAILS_BATCH) {
                // Other hosts' change requests are not found here; ask only
                // for this host's.
                let mine: Vec<(usize, &ChangeRef)> = chunk
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| self.own_repo(&c.repo).is_ok())
                    .collect();
                let mut slots: Vec<Option<Result<ChangeDetails>>> = chunk
                    .iter()
                    .map(|c| self.own_repo(&c.repo).err().map(Err))
                    .collect();
                if !mine.is_empty() {
                    let mut vars = serde_json::Map::new();
                    for (alias, (_, c)) in mine.iter().enumerate() {
                        vars.insert(format!("o{alias}"), json!(c.repo.owner));
                        vars.insert(format!("n{alias}"), json!(c.repo.name));
                        vars.insert(format!("k{alias}"), json!(c.number));
                    }
                    let response = self
                        .graphql(
                            "ChangeDetails",
                            &queries::details(mine.len()),
                            Value::Object(vars),
                        )
                        .await?;
                    for (alias, (slot, c)) in mine.iter().enumerate() {
                        let alias = format!("c{alias}");
                        let pr = response
                            .data
                            .get(&alias)
                            .and_then(|r| r.get("pullRequest"))
                            .filter(|v| !v.is_null());
                        slots[*slot] = Some(match pr {
                            Some(pr) => self
                                .decode::<raw::RawDetails>("ChangeDetails", pr.clone())
                                .map(|d| {
                                    let d = d.into_model(self.host());
                                    self.remember(&d.summary);
                                    d
                                }),
                            None => Err(match response.error_at(&alias) {
                                Some(e) if e.kind.as_deref() == Some("FORBIDDEN") => {
                                    GitHostError::Forbidden {
                                        message: e.message.clone(),
                                    }
                                }
                                _ => GitHostError::NotFound {
                                    what: c.to_string(),
                                },
                            }),
                        });
                    }
                }
                out.extend(
                    slots.into_iter().map(|s| {
                        s.unwrap_or_else(|| Err(self.protocol("change request left out")))
                    }),
                );
            }
            Ok(out)
        })
    }

    fn merge_base<'a>(
        &'a self,
        repo: &'a RepoRef,
        base_sha: &'a str,
        head_sha: &'a str,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            self.own_repo(repo)?;
            let key = (repo.clone(), base_sha.to_owned(), head_sha.to_owned());
            if let Some(sha) = lock(&self.merge_bases).get(&key) {
                return Ok(sha.clone());
            }
            let url = self.rest(&format!(
                "/repos/{}/{}/compare/{}...{}?per_page=1",
                segment(&repo.owner),
                segment(&repo.name),
                segment(base_sha),
                segment(head_sha)
            ));
            let response = self
                .http
                .rest_get(
                    &url,
                    "application/vnd.github+json",
                    &format!("{repo} {base_sha}...{head_sha}"),
                )
                .await?;
            let compare: raw::RestCompare = serde_json::from_slice(&response.body)
                .map_err(|e| self.protocol(format!("compare: {e}")))?;
            let sha = compare.merge_base_commit.sha;
            lock(&self.merge_bases).insert(key, sha.clone());
            Ok(sha)
        })
    }

    fn files<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Page<ChangedFile>>> {
        Box::pin(async move {
            self.own_repo(&change.repo)?;
            let page = page_number(after);
            let url = self.rest(&format!(
                "/repos/{}/{}/pulls/{}/files?per_page=100&page={page}",
                segment(&change.repo.owner),
                segment(&change.repo.name),
                change.number
            ));
            let response = self
                .http
                .rest_get(&url, "application/vnd.github+json", &change.to_string())
                .await?;
            let files: Vec<raw::RestFile> = serde_json::from_slice(&response.body)
                .map_err(|e| self.protocol(format!("files: {e}")))?;
            Ok(Page {
                items: files.into_iter().map(raw::RestFile::into_model).collect(),
                next: has_next(response.link.as_deref()).then(|| Cursor((page + 1).to_string())),
                total: None,
            })
        })
    }

    fn file_at<'a>(
        &'a self,
        repo: &'a RepoRef,
        path: &'a str,
        sha: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>>> {
        Box::pin(async move {
            self.own_repo(repo)?;
            let url = self.rest(&format!(
                "/repos/{}/{}/contents/{}?ref={}",
                segment(&repo.owner),
                segment(&repo.name),
                path_segments(path.trim_start_matches('/')),
                segment(sha)
            ));
            match self
                .http
                .rest_get(
                    &url,
                    "application/vnd.github.raw+json",
                    &format!("{path} at {sha}"),
                )
                .await
            {
                Ok(r) => Ok(Some(r.body.to_vec())),
                Err(GitHostError::NotFound { .. }) => Ok(None),
                Err(e) => Err(e),
            }
        })
    }

    fn threads<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Page<ReviewThread>>> {
        Box::pin(async move {
            let query = queries::threads();
            let (query, after) = (&query, after.map(|c| &c.0));
            let pr = self
                .shrinking("Threads", LIST_PAGE, move |first| {
                    self.on_change(
                        change,
                        "Threads",
                        query,
                        json!({ "after": after, "first": first }),
                    )
                })
                .await?;
            let threads: raw::Connection<raw::RawThread> = self.decode(
                "Threads",
                pr.get("reviewThreads").cloned().unwrap_or_default(),
            )?;
            Ok(threads.into_page(raw::RawThread::into_model))
        })
    }

    fn reviews<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Page<Review>>> {
        Box::pin(async move {
            let query = queries::reviews();
            let (query, after) = (&query, after.map(|c| &c.0));
            let pr = self
                .shrinking("Reviews", LIST_PAGE, move |first| {
                    self.on_change(
                        change,
                        "Reviews",
                        query,
                        json!({ "after": after, "first": first }),
                    )
                })
                .await?;
            let reviews: raw::Connection<raw::RawReview> =
                self.decode("Reviews", pr.get("reviews").cloned().unwrap_or_default())?;
            Ok(reviews.into_page(raw::RawReview::into_model))
        })
    }

    fn checks<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Checks>> {
        Box::pin(async move {
            let query = queries::checks();
            let (query, after) = (&query, after.map(|c| &c.0));
            let pr = self
                .shrinking("Checks", LIST_PAGE, move |first| {
                    self.on_change(
                        change,
                        "Checks",
                        query,
                        json!({ "after": after, "first": first }),
                    )
                })
                .await?;
            let head_sha = pr
                .get("headRefOid")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let rollup = pr
                .pointer("/commits/nodes/0/commit/statusCheckRollup")
                .filter(|v| !v.is_null());
            let Some(rollup) = rollup else {
                return Ok(Checks {
                    head_sha,
                    state: None,
                    checks: Page {
                        items: Vec::new(),
                        next: None,
                        total: Some(0),
                    },
                });
            };
            let state = rollup
                .get("state")
                .and_then(Value::as_str)
                .map(raw::check_state);
            let contexts: raw::Connection<raw::RawCheck> = self.decode(
                "Checks",
                rollup.get("contexts").cloned().unwrap_or_default(),
            )?;
            let page = contexts.into_page(raw::RawCheck::into_model);
            Ok(Checks {
                head_sha,
                state,
                checks: Page {
                    items: page.items.into_iter().flatten().collect(),
                    next: page.next,
                    total: page.total,
                },
            })
        })
    }

    fn conversation<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Page<TimelineItem>>> {
        Box::pin(async move {
            let query = queries::conversation();
            let (query, after) = (&query, after.map(|c| &c.0));
            let pr = self
                .shrinking("Conversation", LIST_PAGE, move |first| {
                    self.on_change(
                        change,
                        "Conversation",
                        query,
                        json!({ "after": after, "first": first }),
                    )
                })
                .await?;
            let items: raw::Connection<raw::RawTimelineItem> = self.decode(
                "Conversation",
                pr.get("timelineItems").cloned().unwrap_or_default(),
            )?;
            let page = items.into_page(raw::RawTimelineItem::into_model);
            Ok(Page {
                items: page.items.into_iter().flatten().collect(),
                next: page.next,
                total: page.total,
            })
        })
    }

    fn pending_review<'a>(
        &'a self,
        change: &'a ChangeRef,
    ) -> BoxFuture<'a, Result<Option<Review>>> {
        Box::pin(async move {
            let pr = self
                .on_change(
                    change,
                    "PendingReview",
                    &queries::pending_review(),
                    json!({}),
                )
                .await?;
            let reviews: raw::Nodes<raw::RawReview> = self.decode(
                "PendingReview",
                pr.get("reviews").cloned().unwrap_or_default(),
            )?;
            Ok(reviews
                .into_vec()
                .into_iter()
                .map(raw::RawReview::into_model)
                .find(|r| r.state == ReviewState::Pending))
        })
    }

    fn start_review<'a>(
        &'a self,
        change: &'a ChangeRef,
        commit_sha: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Review>> {
        Box::pin(async move {
            let id = self.node_id(change).await?;
            let v = self
                .mutate(
                    "StartReview",
                    &queries::start_review(),
                    json!({ "change": id, "commit": commit_sha }),
                    "addPullRequestReview",
                )
                .await?;
            let review: raw::RawReview = self.decode(
                "StartReview",
                v.get("pullRequestReview").cloned().unwrap_or_default(),
            )?;
            Ok(review.into_model())
        })
    }

    fn add_thread<'a>(
        &'a self,
        review: &'a ReviewId,
        thread: &'a NewThread,
    ) -> BoxFuture<'a, Result<ReviewThread>> {
        Box::pin(async move {
            let file = thread.subject == ThreadSubject::File;
            let line = if file { None } else { thread.line };
            if !file && line.is_none() {
                return Err(GitHostError::Rejected {
                    message: "a line thread needs a line".into(),
                });
            }
            let start_line = if file { None } else { thread.start_line };
            let vars = json!({
                "review": review.0,
                "path": thread.path,
                "body": thread.body,
                "line": line,
                "side": (!file).then(|| raw::side_name(thread.side)),
                "startLine": start_line,
                "startSide": start_line.map(|_| raw::side_name(thread.start_side.unwrap_or(thread.side))),
                "subject": if file { "FILE" } else { "LINE" },
            });
            let v = self
                .mutate(
                    "AddThread",
                    &queries::add_thread(),
                    vars,
                    "addPullRequestReviewThread",
                )
                .await?;
            let t: raw::RawThread =
                self.decode("AddThread", v.get("thread").cloned().unwrap_or_default())?;
            Ok(t.into_model())
        })
    }

    fn reply<'a>(
        &'a self,
        thread: &'a ThreadId,
        review: Option<&'a ReviewId>,
        body: &'a str,
    ) -> BoxFuture<'a, Result<ThreadComment>> {
        Box::pin(async move {
            let v = self
                .mutate(
                    "Reply",
                    &queries::reply(),
                    json!({ "thread": thread.0, "review": review.map(|r| &r.0), "body": body }),
                    "addPullRequestReviewThreadReply",
                )
                .await?;
            let c: raw::RawThreadComment =
                self.decode("Reply", v.get("comment").cloned().unwrap_or_default())?;
            Ok(c.into_model())
        })
    }

    fn edit_review_comment<'a>(
        &'a self,
        comment: &'a CommentId,
        body: &'a str,
    ) -> BoxFuture<'a, Result<ThreadComment>> {
        Box::pin(async move {
            let v = self
                .mutate(
                    "EditReviewComment",
                    &queries::edit_review_comment(),
                    json!({ "comment": comment.0, "body": body }),
                    "updatePullRequestReviewComment",
                )
                .await?;
            let c: raw::RawThreadComment = self.decode(
                "EditReviewComment",
                v.get("pullRequestReviewComment")
                    .cloned()
                    .unwrap_or_default(),
            )?;
            Ok(c.into_model())
        })
    }

    fn delete_review_comment<'a>(&'a self, comment: &'a CommentId) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.mutate(
                "DeleteReviewComment",
                &queries::delete_review_comment(),
                json!({ "comment": comment.0 }),
                "deletePullRequestReviewComment",
            )
            .await?;
            Ok(())
        })
    }

    fn set_thread_resolved<'a>(
        &'a self,
        thread: &'a ThreadId,
        resolved: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let (op, field) = if resolved {
                ("ResolveThread", "resolveReviewThread")
            } else {
                ("UnresolveThread", "unresolveReviewThread")
            };
            let v = self
                .mutate(
                    op,
                    &queries::resolve_thread(resolved),
                    json!({ "thread": thread.0 }),
                    field,
                )
                .await?;
            match v.pointer("/thread/isResolved").and_then(Value::as_bool) {
                Some(r) if r == resolved => Ok(()),
                _ => Err(self.protocol(format!("{op}: the thread did not change"))),
            }
        })
    }

    fn submit_review<'a>(
        &'a self,
        review: &'a ReviewId,
        verdict: Verdict,
        body: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Review>> {
        Box::pin(async move {
            let event = match verdict {
                Verdict::Comment => "COMMENT",
                Verdict::Approve => "APPROVE",
                Verdict::RequestChanges => "REQUEST_CHANGES",
            };
            let v = self
                .mutate(
                    "SubmitReview",
                    &queries::submit_review(),
                    json!({ "review": review.0, "event": event, "body": body }),
                    "submitPullRequestReview",
                )
                .await?;
            let r: raw::RawReview = self.decode(
                "SubmitReview",
                v.get("pullRequestReview").cloned().unwrap_or_default(),
            )?;
            Ok(r.into_model())
        })
    }

    fn discard_review<'a>(&'a self, review: &'a ReviewId) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.mutate(
                "DiscardReview",
                &queries::discard_review(),
                json!({ "review": review.0 }),
                "deletePullRequestReview",
            )
            .await?;
            Ok(())
        })
    }

    fn post_comment<'a>(
        &'a self,
        change: &'a ChangeRef,
        body: &'a str,
    ) -> BoxFuture<'a, Result<Comment>> {
        Box::pin(async move {
            let id = self.node_id(change).await?;
            let v = self
                .mutate(
                    "PostComment",
                    &queries::post_comment(),
                    json!({ "subject": id, "body": body }),
                    "addComment",
                )
                .await?;
            let c: raw::RawComment = self.decode(
                "PostComment",
                v.pointer("/commentEdge/node").cloned().unwrap_or_default(),
            )?;
            Ok(c.into_model())
        })
    }

    fn edit_comment<'a>(
        &'a self,
        comment: &'a CommentId,
        body: &'a str,
    ) -> BoxFuture<'a, Result<Comment>> {
        Box::pin(async move {
            let v = self
                .mutate(
                    "EditComment",
                    &queries::edit_comment(),
                    json!({ "comment": comment.0, "body": body }),
                    "updateIssueComment",
                )
                .await?;
            let c: raw::RawComment = self.decode(
                "EditComment",
                v.get("issueComment").cloned().unwrap_or_default(),
            )?;
            Ok(c.into_model())
        })
    }

    fn create_change<'a>(
        &'a self,
        repo: &'a RepoRef,
        change: &'a NewChange,
    ) -> BoxFuture<'a, Result<ChangeRequest>> {
        Box::pin(async move {
            self.own_repo(repo)?;
            let response = self
                .graphql(
                    "RepositoryId",
                    &queries::repository_id(),
                    json!({ "owner": repo.owner, "name": repo.name }),
                )
                .await?;
            let id = response
                .data
                .pointer("/repository/id")
                .and_then(Value::as_str)
                .ok_or_else(|| GitHostError::NotFound {
                    what: repo.to_string(),
                })?
                .to_owned();
            let v = self
                .mutate(
                    "CreateChange",
                    &queries::create_change(),
                    json!({
                        "repo": id,
                        "base": change.base,
                        "head": change.head,
                        "title": change.title,
                        "body": change.body,
                        "draft": change.draft,
                    }),
                    "createPullRequest",
                )
                .await?;
            let summary: raw::RawSummary = self.decode(
                "CreateChange",
                v.get("pullRequest").cloned().unwrap_or_default(),
            )?;
            let created = summary.into_model(self.host());
            self.remember(&created);
            Ok(created)
        })
    }
}
