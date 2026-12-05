// SPDX-License-Identifier: Apache-2.0

//! `mods/search`: browsing mods on GitHub (#936, ADR 0055, "Browsing mods
//! on GitHub").
//!
//! Discovery only. The query is `topic:coqo-mods` plus the text the user
//! typed, and nothing else: no workspace, repository, file or installed-mod
//! information. It is sent with the token of the signed-in github.com
//! account when there is one (through the code hosts' `TokenSource`, so the
//! token never leaves the daemon) and anonymously otherwise.
//!
//! Each `(text, page)` answer is kept for 60 seconds, and one search runs
//! at a time: a search that arrives while another is running waits, and is
//! dropped if a newer one arrived meanwhile (the UI only wants the last).
//! A rate limit is an answer (`rateLimited`), not an error.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use coqo_githost::auth::GITHUB;
use coqo_githost::github::{GitHub, GitHubConfig, RepoSearchPage, SEARCH_TEXT_LIMIT};
use coqo_githost::remote::RemoteKey;
use coqo_githost::{GitHostError, TokenSource};
use coqo_mods::lock::{Lock, LockSource};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::mods::{
    self as mm, ModSearchHit, ModSearchInstalled, ModSearchRateLimited, ModSearchResults,
    SearchParams,
};
use coqo_protocol::{Access, ErrorObject, Router};

/// The GitHub topic a repository carries to be listed.
pub const TOPIC: &str = "coqo-mods";
/// How long an answer is kept.
const CACHE_MS: i64 = 60_000;
/// Answers kept at most.
const CACHE_ENTRIES: usize = 64;

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Where the repositories come from: github.com in the daemon, a fake in
/// tests.
pub trait RepoSearcher: Send + Sync + std::fmt::Debug {
    /// The repositories with [`TOPIC`] matching `text`, page `page` (from 1).
    fn search<'a>(
        &'a self,
        text: &'a str,
        page: u32,
    ) -> BoxFuture<'a, Result<RepoSearchPage, GitHostError>>;

    /// Whether a search now would carry an account's token.
    fn signed_in(&self) -> BoxFuture<'_, bool>;
}

/// github.com's search API through `coqo-githost`.
pub struct GitHubSearcher {
    tokens: Arc<dyn TokenSource>,
    /// Where the API is: `None` is `https://api.github.com`; tests point it
    /// at a fake on a loopback address (plain `http`).
    api: Option<String>,
    client: OnceLock<Result<GitHub, String>>,
}

impl std::fmt::Debug for GitHubSearcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubSearcher")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

impl GitHubSearcher {
    /// With the code hosts' tokens, and `api` as the API's base (`None`:
    /// github.com's).
    pub fn new(tokens: Arc<dyn TokenSource>, api: Option<String>) -> Self {
        Self {
            tokens,
            api,
            client: OnceLock::new(),
        }
    }

    fn client(&self) -> Result<&GitHub, GitHostError> {
        self.client
            .get_or_init(|| {
                let agent = crate::code_hosts::user_agent();
                match &self.api {
                    None => GitHub::new(
                        GitHubConfig::for_host("github.com"),
                        Arc::clone(&self.tokens),
                        &agent,
                    ),
                    Some(base) => GitHub::new_loopback_http(
                        GitHubConfig {
                            host: "github.com".into(),
                            graphql_url: format!("{base}/graphql"),
                            rest_url: base.clone(),
                            web_url: "https://github.com".into(),
                        },
                        Arc::clone(&self.tokens),
                        &agent,
                    ),
                }
                .map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(|message| GitHostError::Network {
                host: "github.com".into(),
                message: message.clone(),
            })
    }
}

impl RepoSearcher for GitHubSearcher {
    fn search<'a>(
        &'a self,
        text: &'a str,
        page: u32,
    ) -> BoxFuture<'a, Result<RepoSearchPage, GitHostError>> {
        Box::pin(async move { self.client()?.search_repositories(TOPIC, text, page).await })
    }

    fn signed_in(&self) -> BoxFuture<'_, bool> {
        Box::pin(async move { self.tokens.token(GITHUB, "github.com").await.is_ok() })
    }
}

#[derive(Debug)]
struct Cached {
    at: i64,
    page: RepoSearchPage,
}

/// The search service.
pub struct ModSearch {
    /// The daemon's data directory: the lock says what is installed.
    data: PathBuf,
    searcher: Arc<dyn RepoSearcher>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    cache: Mutex<HashMap<(String, u32), Cached>>,
    /// One search at a time.
    gate: tokio::sync::Mutex<()>,
    /// The number of the newest search that missed the cache.
    newest: AtomicU64,
}

impl std::fmt::Debug for ModSearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModSearch")
            .field("searcher", &self.searcher)
            .finish_non_exhaustive()
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl ModSearch {
    /// Searching with `searcher`, for the mods under `data`.
    pub fn new(data: &Path, searcher: Arc<dyn RepoSearcher>) -> Arc<Self> {
        Self::with_clock(data, searcher, Arc::new(now_ms))
    }

    /// [`new`](Self::new) with a clock (Unix ms) tests can move.
    pub fn with_clock(
        data: &Path,
        searcher: Arc<dyn RepoSearcher>,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            data: data.to_owned(),
            searcher,
            clock,
            cache: Mutex::default(),
            gate: tokio::sync::Mutex::new(()),
            newest: AtomicU64::new(0),
        })
    }

    fn cached(&self, key: &(String, u32)) -> Option<RepoSearchPage> {
        let now = (self.clock)();
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache
            .get(key)
            .filter(|c| now - c.at < CACHE_MS)
            .map(|c| c.page.clone())
    }

    fn remember(&self, key: (String, u32), page: &RepoSearchPage) {
        let now = (self.clock)();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, c| now - c.at < CACHE_MS);
        if cache.len() >= CACHE_ENTRIES
            && let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, c)| c.at)
                .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest);
        }
        cache.insert(
            key,
            Cached {
                at: now,
                page: page.clone(),
            },
        );
    }

    /// The installed git mods by repository: `(key, id, commit)`.
    fn installed(&self) -> Vec<(RemoteKey, String, String)> {
        let Ok(lock) = Lock::load(&Lock::path_in(&self.data)) else {
            return Vec::new();
        };
        lock.mods
            .iter()
            .filter_map(|m| match &m.source {
                LockSource::Git(pin) => Some((
                    RemoteKey::parse(&pin.url)?,
                    m.id.clone(),
                    pin.commit.clone(),
                )),
                LockSource::Local(_) => None,
            })
            .collect()
    }

    fn answer(&self, page: &RepoSearchPage) -> ModSearchResults {
        let installed = self.installed();
        let results = page
            .items
            .iter()
            .map(|r| {
                let key = RemoteKey::new("github.com", &r.full_name);
                let installed =
                    installed
                        .iter()
                        .find(|(k, ..)| *k == key)
                        .map(|(_, id, commit)| ModSearchInstalled {
                            id: id.clone(),
                            commit: commit.clone(),
                        });
                ModSearchHit {
                    full_name: r.full_name.clone(),
                    description: r.description.clone(),
                    stars: r.stars,
                    pushed_at: r.pushed_at.clone(),
                    html_url: r.html_url.clone(),
                    default_branch: r.default_branch.clone(),
                    archived: r.archived,
                    installed,
                }
            })
            .collect();
        ModSearchResults {
            results,
            total: page.total,
            authenticated: page.authenticated,
            rate_limited: None,
        }
    }

    /// `mods/search`.
    pub async fn search(&self, p: SearchParams) -> Result<ModSearchResults, ErrorObject> {
        let text: String = p
            .text
            .as_deref()
            .unwrap_or_default()
            .trim()
            .chars()
            .take(SEARCH_TEXT_LIMIT)
            .collect();
        let key = (text, p.page.unwrap_or(1).max(1));
        if let Some(page) = self.cached(&key) {
            return Ok(self.answer(&page));
        }
        let mine = self.newest.fetch_add(1, Ordering::SeqCst) + 1;
        let _one_at_a_time = self.gate.lock().await;
        if self.newest.load(Ordering::SeqCst) != mine {
            return Err(ErrorObject::new(
                codes::MOD_BUSY,
                "a newer search replaced this one",
            ));
        }
        // An equal search may have finished while this one waited.
        if let Some(page) = self.cached(&key) {
            return Ok(self.answer(&page));
        }
        tracing::debug!(target: "mod", page = key.1, "searching GitHub for mods");
        match self.searcher.search(&key.0, key.1).await {
            Ok(page) => {
                self.remember(key, &page);
                Ok(self.answer(&page))
            }
            Err(GitHostError::RateLimited { reset_at, .. }) => Ok(ModSearchResults {
                results: Vec::new(),
                total: 0,
                authenticated: self.searcher.signed_in().await,
                rate_limited: Some(ModSearchRateLimited { reset_at }),
            }),
            Err(e) => {
                tracing::info!(target: "mod", error = %e, "the mod search failed");
                Err(ErrorObject::new(codes::MOD_FETCH_FAILED, e.to_string()))
            }
        }
    }
}

/// Register `mods/search`, searching github.com with the code hosts'
/// tokens. `api` moves the API for tests (`None` in the daemon).
pub fn register(
    router: Router,
    data: &Path,
    tokens: Arc<dyn TokenSource>,
    api: Option<String>,
) -> Router {
    let service = ModSearch::new(data, Arc::new(GitHubSearcher::new(tokens, api)));
    register_service(router, service)
}

/// Register `mods/search` on `service`.
pub fn register_service(router: Router, service: Arc<ModSearch>) -> Router {
    router.method_with::<mm::Search, _, _>(Access::daemon(), move |_, p: SearchParams| {
        let service = Arc::clone(&service);
        async move { service.search(p).await }
    })
}
