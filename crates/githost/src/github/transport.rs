// SPDX-License-Identifier: Apache-2.0

//! HTTPS to the GitHub API: tokens, the ETag cache, rate limits and error
//! mapping.
//!
//! - Every request carries `Authorization: bearer <token>` (from the
//!   [`TokenSource`], asked per request so a refreshed token is used at
//!   once), a `User-Agent`, `Accept` and `X-GitHub-Api-Version`.
//! - REST `GET`s are conditional: the last `ETag` of a URL goes out as
//!   `If-None-Match`, and a `304` (which GitHub does not count against the
//!   rate limit) answers from the cache.
//! - Rate limits: `X-RateLimit-*` headers (both APIs) and GraphQL's
//!   `rateLimit { cost remaining resetAt }` update [`RateLimitState`].
//!   When a bucket is empty, or GitHub asks to slow down (a secondary
//!   limit: `Retry-After`, else a minute doubling up to 15), requests to
//!   that bucket fail fast with [`GitHostError::RateLimited`] until the
//!   reset, without touching the network.
//! - Reads (REST `GET`s and GraphQL queries, never mutations) that fail
//!   fast with a 502, 503 or 504 are sent again, twice, after a short
//!   wait: GitHub's gateway drops a request now and then. A 5xx that took
//!   long is the server giving up on the query; sending it again would only
//!   wait again, so it is returned for the caller to ask for less (see
//!   `GitHub::shrinking`).
//! - Redirects are followed only within the same origin, so the token
//!   never goes to another host.

use std::collections::HashMap;
use std::hash::{Hash as _, Hasher as _};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, Request, StatusCode, Uri, header};
use http_body_util::{BodyExt as _, Full};
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::TokioExecutor;
use serde_json::Value;

use crate::auth::{AuthError, GITHUB, Secret, TokenSource};
use crate::{GitHostError, Quota, RateLimitKind, RateLimitState, Result};

/// How long one request may take.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Redirects followed per request (renamed repositories answer with one).
const MAX_REDIRECTS: usize = 3;
/// The largest response read.
pub(crate) const MAX_BODY: usize = 32 << 20;
/// ETag cache: entries, total bytes, and the largest entry kept.
const CACHE_ENTRIES: usize = 512;
const CACHE_BYTES: usize = 32 << 20;
const CACHE_ENTRY_BYTES: usize = 4 << 20;
/// Secondary limits without a `Retry-After`: wait this, doubling per
/// repeat, up to the cap.
const SECONDARY_BASE_MS: i64 = 60_000;
const SECONDARY_CAP_MS: i64 = 15 * 60_000;
/// Reads that fail with a gateway error are sent again this many times.
const READ_RETRIES: u32 = 2;
/// The wait before the first resend; it doubles for the next.
const READ_RETRY_BACKOFF: Duration = Duration::from_secs(1);
/// A 5xx slower than this is a server-side timeout, not a dropped
/// request: not sent again.
const SLOW_FAILURE: Duration = Duration::from_secs(5);
/// Warn in the log when a bucket has less than this fraction left.
const LOW_QUOTA_FRACTION: u64 = 10;

/// Which rate-limit bucket a request draws on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bucket {
    Graphql,
    Rest,
    /// The search API's own limit (30 a minute signed in, 10 anonymous).
    Search,
}

/// A REST response.
#[derive(Clone, Debug)]
pub(crate) struct RestResponse {
    pub body: Bytes,
    /// The `Link` header, for paging.
    pub link: Option<String>,
}

/// One GraphQL error.
#[derive(Clone, Debug, serde::Deserialize)]
pub(crate) struct GraphqlError {
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub path: Vec<Value>,
}

/// A GraphQL response: its data (possibly partial) and errors.
#[derive(Debug)]
pub(crate) struct GraphqlResponse {
    pub data: Value,
    pub errors: Vec<GraphqlError>,
}

impl GraphqlResponse {
    /// The first error whose path starts with `alias`.
    pub fn error_at(&self, alias: &str) -> Option<&GraphqlError> {
        self.errors
            .iter()
            .find(|e| e.path.first().and_then(Value::as_str) == Some(alias))
    }
}

#[derive(Clone, Debug)]
struct Cached {
    etag: String,
    body: Bytes,
    link: Option<String>,
    seq: u64,
}

#[derive(Debug, Default)]
struct Cache {
    entries: HashMap<String, Cached>,
    bytes: usize,
    seq: u64,
    /// A hash of the token the entries were fetched with: another token
    /// (another account) must not see them.
    token_hash: Option<u64>,
}

impl Cache {
    fn check_token(&mut self, token: &Secret) {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        token.expose().hash(&mut h);
        let hash = h.finish();
        if self.token_hash != Some(hash) {
            self.entries.clear();
            self.bytes = 0;
            self.token_hash = Some(hash);
        }
    }

    fn get(&self, url: &str) -> Option<&Cached> {
        self.entries.get(url)
    }

    fn put(&mut self, url: &str, etag: String, body: Bytes, link: Option<String>) {
        if body.len() > CACHE_ENTRY_BYTES {
            self.remove(url);
            return;
        }
        self.remove(url);
        self.seq += 1;
        self.bytes += body.len();
        self.entries.insert(
            url.to_owned(),
            Cached {
                etag,
                body,
                link,
                seq: self.seq,
            },
        );
        while self.entries.len() > CACHE_ENTRIES || self.bytes > CACHE_BYTES {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, c)| c.seq)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.remove(&oldest);
        }
    }

    fn remove(&mut self, url: &str) {
        if let Some(old) = self.entries.remove(url) {
            self.bytes -= old.body.len();
        }
    }
}

#[derive(Debug, Default)]
struct Limits {
    graphql: Option<Quota>,
    rest: Option<Quota>,
    last_graphql_cost: Option<u64>,
    /// Per bucket: fail fast until then (Unix ms), and why.
    graphql_block: Option<(i64, RateLimitKind)>,
    rest_block: Option<(i64, RateLimitKind)>,
    /// The search bucket. Not part of [`RateLimitState`]: searching is
    /// the user's own, and must not slow the inbox.
    search: Option<Quota>,
    search_block: Option<(i64, RateLimitKind)>,
    /// Secondary limits hit in a row.
    strikes: u32,
}

impl Limits {
    fn quota(&mut self, bucket: Bucket) -> &mut Option<Quota> {
        match bucket {
            Bucket::Graphql => &mut self.graphql,
            Bucket::Rest => &mut self.rest,
            Bucket::Search => &mut self.search,
        }
    }

    fn block(&mut self, bucket: Bucket) -> &mut Option<(i64, RateLimitKind)> {
        match bucket {
            Bucket::Graphql => &mut self.graphql_block,
            Bucket::Rest => &mut self.rest_block,
            Bucket::Search => &mut self.search_block,
        }
    }
}

/// The clock, Unix ms. Tests replace it.
pub(crate) type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// The HTTPS client of one GitHub host.
pub(crate) struct Transport {
    host: String,
    client: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
    user_agent: HeaderValue,
    tokens: Arc<dyn TokenSource>,
    cache: Mutex<Cache>,
    limits: Mutex<Limits>,
    clock: Clock,
    allow_http: bool,
    /// The wait before resending a read ([`READ_RETRY_BACKOFF`]; tests
    /// shorten it).
    retry_backoff: Duration,
}

impl std::fmt::Debug for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transport")
            .field("host", &self.host)
            .field("user_agent", &self.user_agent)
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Transport {
    pub(crate) fn new(
        host: &str,
        tokens: Arc<dyn TokenSource>,
        user_agent: &str,
        allow_http: bool,
        clock: Clock,
    ) -> Result<Self> {
        let tls = hyper_rustls::HttpsConnectorBuilder::new()
            .with_provider_and_native_roots(rustls::crypto::ring::default_provider())
            .map_err(|e| GitHostError::Network {
                host: host.to_owned(),
                message: format!("the system's root certificates: {e}"),
            })?;
        let tls = if allow_http {
            tls.https_or_http()
        } else {
            tls.https_only()
        };
        let connector = tls.enable_http1().build();
        let user_agent = HeaderValue::from_str(user_agent).map_err(|_| GitHostError::Protocol {
            host: host.to_owned(),
            message: "bad User-Agent".into(),
        })?;
        Ok(Self {
            host: host.to_owned(),
            client: Client::builder(TokioExecutor::new()).build(connector),
            user_agent,
            tokens,
            cache: Mutex::default(),
            limits: Mutex::default(),
            clock,
            allow_http,
            retry_backoff: READ_RETRY_BACKOFF,
        })
    }

    /// Shorten the wait before resending a read.
    #[cfg(test)]
    pub(crate) fn set_retry_backoff(&mut self, wait: Duration) {
        self.retry_backoff = wait;
    }

    pub(crate) fn now(&self) -> i64 {
        (self.clock)()
    }

    pub(crate) fn rate_limit(&self) -> RateLimitState {
        let now = self.now();
        let l = lock(&self.limits);
        let backoff_until = [l.graphql_block, l.rest_block]
            .into_iter()
            .flatten()
            .map(|(until, _)| until)
            .filter(|&until| until > now)
            .max();
        RateLimitState {
            graphql: l.graphql,
            rest: l.rest,
            last_graphql_cost: l.last_graphql_cost,
            backoff_until,
        }
    }

    fn network(&self, message: impl std::fmt::Display) -> GitHostError {
        GitHostError::Network {
            host: self.host.clone(),
            message: message.to_string(),
        }
    }

    fn protocol(&self, message: impl std::fmt::Display) -> GitHostError {
        GitHostError::Protocol {
            host: self.host.clone(),
            message: message.to_string(),
        }
    }

    fn check_url(&self, url: &str) -> Result<Uri> {
        let uri: Uri = url
            .parse()
            .map_err(|_| self.protocol(format!("not a URL: {url}")))?;
        let ok = match uri.scheme_str() {
            Some("https") => true,
            // Plain http is for a fake host on this machine only.
            Some("http") => {
                self.allow_http
                    && uri.host().is_some_and(|h| {
                        h.starts_with("127.") || matches!(h, "localhost" | "[::1]")
                    })
            }
            _ => false,
        };
        if !ok || uri.host().is_none() {
            return Err(self.protocol(format!("refusing a non-https URL: {url}")));
        }
        Ok(uri)
    }

    async fn token(&self) -> Result<Secret> {
        self.tokens
            .token(GITHUB, &self.host)
            .await
            .map_err(|e: AuthError| GitHostError::Auth {
                host: self.host.clone(),
                message: e.to_string(),
            })
    }

    /// Fail fast while `bucket` is blocked.
    fn check_block(&self, bucket: Bucket) -> Result<()> {
        let now = self.now();
        let mut l = lock(&self.limits);
        match *l.block(bucket) {
            Some((until, kind)) if until > now => Err(GitHostError::RateLimited {
                host: self.host.clone(),
                kind,
                reset_at: until,
            }),
            Some(_) => {
                *l.block(bucket) = None;
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Record the `X-RateLimit-*` headers of a response.
    fn record_headers(&self, bucket: Bucket, headers: &HeaderMap) {
        let num =
            |name: &str| -> Option<u64> { headers.get(name)?.to_str().ok()?.trim().parse().ok() };
        let (Some(limit), Some(remaining), Some(reset)) = (
            num("x-ratelimit-limit"),
            num("x-ratelimit-remaining"),
            num("x-ratelimit-reset"),
        ) else {
            return;
        };
        let reset_at = i64::try_from(reset).unwrap_or(i64::MAX / 1000) * 1000;
        self.record_quota(
            bucket,
            Quota {
                limit,
                remaining,
                reset_at,
            },
            None,
        );
    }

    /// Record a bucket's quota (and a GraphQL request's cost); block the
    /// bucket when it is empty.
    pub(crate) fn record_quota(&self, bucket: Bucket, quota: Quota, cost: Option<u64>) {
        let mut l = lock(&self.limits);
        *l.quota(bucket) = Some(quota);
        if cost.is_some() {
            l.last_graphql_cost = cost;
        }
        if quota.remaining == 0 {
            *l.block(bucket) = Some((quota.reset_at, RateLimitKind::Primary));
        }
        drop(l);
        let what = match bucket {
            Bucket::Graphql => "graphql",
            Bucket::Rest => "rest",
            Bucket::Search => "search",
        };
        if quota.limit > 0 && quota.remaining * LOW_QUOTA_FRACTION < quota.limit {
            tracing::warn!(
                host = %self.host,
                bucket = what,
                remaining = quota.remaining,
                limit = quota.limit,
                reset_at = quota.reset_at,
                "GitHub rate limit running low"
            );
        } else {
            tracing::debug!(
                host = %self.host,
                bucket = what,
                remaining = quota.remaining,
                limit = quota.limit,
                cost = ?cost,
                "GitHub rate limit"
            );
        }
    }

    /// Block `bucket` and return the error for it.
    fn rate_limited(&self, bucket: Bucket, kind: RateLimitKind, until: i64) -> GitHostError {
        let mut l = lock(&self.limits);
        *l.block(bucket) = Some((until, kind));
        drop(l);
        tracing::warn!(host = %self.host, reset_at = until, ?kind, "GitHub rate limited; backing off");
        GitHostError::RateLimited {
            host: self.host.clone(),
            kind,
            reset_at: until,
        }
    }

    fn secondary(&self, bucket: Bucket, retry_after: Option<i64>) -> GitHostError {
        let now = self.now();
        let wait = {
            let mut l = lock(&self.limits);
            let strikes = l.strikes;
            l.strikes = l.strikes.saturating_add(1);
            retry_after.map_or_else(
                || (SECONDARY_BASE_MS << strikes.min(8)).min(SECONDARY_CAP_MS),
                |s| s * 1000,
            )
        };
        self.rate_limited(bucket, RateLimitKind::Secondary, now + wait)
    }

    /// Send one request (following same-origin redirects) and read the
    /// response into memory.
    async fn send(
        &self,
        method: Method,
        url: &str,
        headers: &[(header::HeaderName, String)],
        body: Bytes,
        token: Option<&Secret>,
    ) -> Result<(StatusCode, HeaderMap, Bytes)> {
        let mut uri = self.check_url(url)?;
        let origin = (
            uri.scheme_str().map(str::to_owned),
            uri.authority().cloned(),
        );
        let auth = token
            .map(|token| {
                HeaderValue::from_str(&format!("bearer {}", token.expose()))
                    .map_err(|_| self.protocol("the token is not a valid header value"))
            })
            .transpose()?;
        let mut method = method;
        let mut body = body;
        for _ in 0..=MAX_REDIRECTS {
            let mut request = Request::builder()
                .method(method.clone())
                .uri(uri.clone())
                .header(header::USER_AGENT, self.user_agent.clone())
                .header("x-github-api-version", "2022-11-28");
            if let Some(auth) = &auth {
                request = request.header(header::AUTHORIZATION, auth.clone());
            }
            for (name, value) in headers {
                request = request.header(name, value);
            }
            if !body.is_empty() {
                request = request.header(header::CONTENT_TYPE, "application/json");
            }
            let request = request
                .body(Full::new(body.clone()))
                .map_err(|e| self.protocol(e))?;
            let response = self
                .client
                .request(request)
                .await
                .map_err(|e| self.network(e))?;
            let status = response.status();
            if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|l| l.to_str().ok())
                    .ok_or_else(|| self.protocol(format!("HTTP {status} without a Location")))?;
                let next: Uri = if location.starts_with('/') {
                    let mut parts = uri.clone().into_parts();
                    parts.path_and_query = Some(
                        location
                            .parse()
                            .map_err(|_| self.protocol("bad redirect"))?,
                    );
                    Uri::from_parts(parts).map_err(|_| self.protocol("bad redirect"))?
                } else {
                    self.check_url(location)?
                };
                if (
                    next.scheme_str().map(str::to_owned),
                    next.authority().cloned(),
                ) != origin
                {
                    return Err(self.protocol("refusing a redirect to another host"));
                }
                if status == StatusCode::SEE_OTHER {
                    method = Method::GET;
                    body = Bytes::new();
                }
                uri = next;
                continue;
            }
            let headers = response.headers().clone();
            let mut out = Vec::new();
            let mut incoming = response.into_body();
            while let Some(frame) = incoming.frame().await {
                let frame = frame.map_err(|e| self.network(e))?;
                if let Ok(data) = frame.into_data() {
                    if out.len() + data.len() > MAX_BODY {
                        return Err(GitHostError::TooLarge {
                            what: url.to_owned(),
                            limit: MAX_BODY,
                        });
                    }
                    out.extend_from_slice(&data);
                }
            }
            return Ok((status, headers, Bytes::from(out)));
        }
        Err(self.network("too many redirects"))
    }

    /// [`send`](Self::send) within [`TIMEOUT`]. A read (`read` names it;
    /// `None` is a write) that fails fast with a gateway error (502, 503,
    /// 504) is sent again, up to [`READ_RETRIES`] times, waiting
    /// `retry_backoff` and then twice that.
    async fn send_retrying(
        &self,
        read: Option<&str>,
        method: Method,
        url: &str,
        headers: &[(header::HeaderName, String)],
        body: Bytes,
        token: Option<&Secret>,
    ) -> Result<(StatusCode, HeaderMap, Bytes)> {
        let mut attempt = 0;
        loop {
            let started = Instant::now();
            let send = self.send(method.clone(), url, headers, body.clone(), token);
            let result = tokio::time::timeout(TIMEOUT, send)
                .await
                .map_err(|_| self.network("timed out"))?;
            let status = match &result {
                Ok((status, ..)) => *status,
                Err(_) => return result,
            };
            let gateway = matches!(status.as_u16(), 502..=504);
            let Some(what) = read else {
                return result;
            };
            if !gateway || attempt >= READ_RETRIES || started.elapsed() > SLOW_FAILURE {
                return result;
            }
            let wait = self.retry_backoff * (1 << attempt);
            attempt += 1;
            tracing::info!(
                host = %self.host,
                what,
                status = status.as_u16(),
                attempt,
                wait_ms = wait.as_millis(),
                "GitHub gateway error; sending the read again"
            );
            tokio::time::sleep(wait).await;
        }
    }

    /// Map a non-success status to an error.
    fn status_error(
        &self,
        bucket: Bucket,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
        what: &str,
    ) -> GitHostError {
        let message = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        let header_num =
            |name: &str| -> Option<i64> { headers.get(name)?.to_str().ok()?.trim().parse().ok() };
        match status.as_u16() {
            401 => GitHostError::Auth {
                host: self.host.clone(),
                message,
            },
            403 | 429 => {
                let retry_after = header_num("retry-after");
                let remaining = header_num("x-ratelimit-remaining");
                if remaining == Some(0) && retry_after.is_none() {
                    let reset = header_num("x-ratelimit-reset")
                        .map(|s| s * 1000)
                        .unwrap_or_else(|| self.now() + SECONDARY_BASE_MS);
                    self.rate_limited(bucket, RateLimitKind::Primary, reset)
                } else if status.as_u16() == 429
                    || retry_after.is_some()
                    || message.to_ascii_lowercase().contains("rate limit")
                {
                    self.secondary(bucket, retry_after)
                } else {
                    GitHostError::Forbidden { message }
                }
            }
            404 | 410 => GitHostError::NotFound {
                what: what.to_owned(),
            },
            400 | 409 | 422 => GitHostError::Rejected { message },
            500..=599 => GitHostError::Server {
                host: self.host.clone(),
                status: status.as_u16(),
            },
            _ => self.protocol(format!("HTTP {} for {what}", status.as_u16())),
        }
    }

    /// A conditional REST `GET`. `accept` is the media type.
    pub(crate) async fn rest_get(
        &self,
        url: &str,
        accept: &str,
        what: &str,
    ) -> Result<RestResponse> {
        self.check_block(Bucket::Rest)?;
        let token = self.token().await?;
        let cached = {
            let mut cache = lock(&self.cache);
            cache.check_token(&token);
            cache.get(url).cloned()
        };
        let mut headers = vec![(header::ACCEPT, accept.to_owned())];
        if let Some(c) = &cached {
            headers.push((header::IF_NONE_MATCH, c.etag.clone()));
        }
        let (status, response_headers, body) = self
            .send_retrying(
                Some(what),
                Method::GET,
                url,
                &headers,
                Bytes::new(),
                Some(&token),
            )
            .await?;
        self.record_headers(Bucket::Rest, &response_headers);
        if status == StatusCode::NOT_MODIFIED {
            if let Some(c) = cached {
                lock(&self.limits).strikes = 0;
                return Ok(RestResponse {
                    body: c.body,
                    link: c.link,
                });
            }
            return Err(self.protocol("HTTP 304 without a cached response"));
        }
        if !status.is_success() {
            if status == StatusCode::UNAUTHORIZED {
                self.tokens.rejected(GITHUB, &self.host).await;
            }
            return Err(self.status_error(Bucket::Rest, status, &response_headers, &body, what));
        }
        lock(&self.limits).strikes = 0;
        let link = response_headers
            .get(header::LINK)
            .and_then(|l| l.to_str().ok())
            .map(str::to_owned);
        if let Some(etag) = response_headers
            .get(header::ETAG)
            .and_then(|e| e.to_str().ok())
        {
            lock(&self.cache).put(url, etag.to_owned(), body.clone(), link.clone());
        }
        Ok(RestResponse { body, link })
    }

    /// A `GET` on the search API, with the account's token when the host
    /// has one and anonymously when it doesn't (or when it just refused
    /// the token). The second value says which. Not cached: the search
    /// API answers every request against its own, smaller limit.
    pub(crate) async fn search_get(&self, url: &str, what: &str) -> Result<(Bytes, bool)> {
        self.check_block(Bucket::Search)?;
        let mut token = match self.token().await {
            Ok(token) => Some(token),
            Err(e) => {
                tracing::debug!(host = %self.host, error = %e, "searching without a token");
                None
            }
        };
        let headers = [(header::ACCEPT, "application/vnd.github+json".to_owned())];
        loop {
            let (status, response_headers, body) = self
                .send_retrying(
                    Some(what),
                    Method::GET,
                    url,
                    &headers,
                    Bytes::new(),
                    token.as_ref(),
                )
                .await?;
            self.record_headers(Bucket::Search, &response_headers);
            if status == StatusCode::UNAUTHORIZED && token.is_some() {
                // A token the host refuses must not stop discovery.
                self.tokens.rejected(GITHUB, &self.host).await;
                token = None;
                continue;
            }
            if !status.is_success() {
                return Err(self.status_error(
                    Bucket::Search,
                    status,
                    &response_headers,
                    &body,
                    what,
                ));
            }
            lock(&self.limits).strikes = 0;
            return Ok((body, token.is_some()));
        }
    }

    /// A GraphQL request. Errors that stop the whole request (HTTP errors,
    /// a rate limit, errors without data) are an `Err`; per-field errors
    /// stay in the response for the caller.
    pub(crate) async fn graphql(
        &self,
        url: &str,
        operation: &str,
        query: &str,
        variables: Value,
    ) -> Result<GraphqlResponse> {
        self.check_block(Bucket::Graphql)?;
        let token = self.token().await?;
        let body = serde_json::to_vec(&serde_json::json!({
            "operationName": operation,
            "query": query,
            "variables": variables,
        }))
        .map_err(|e| self.protocol(e))?;
        let headers = [(header::ACCEPT, "application/json".to_owned())];
        // A mutation is never sent twice: the first may have gone through.
        let read = (!query.trim_start().starts_with("mutation")).then_some(operation);
        let (status, response_headers, body) = self
            .send_retrying(
                read,
                Method::POST,
                url,
                &headers,
                Bytes::from(body),
                Some(&token),
            )
            .await?;
        self.record_headers(Bucket::Graphql, &response_headers);
        if !status.is_success() {
            if status == StatusCode::UNAUTHORIZED {
                self.tokens.rejected(GITHUB, &self.host).await;
            }
            return Err(self.status_error(
                Bucket::Graphql,
                status,
                &response_headers,
                &body,
                operation,
            ));
        }
        #[derive(serde::Deserialize)]
        struct Envelope {
            #[serde(default)]
            data: Value,
            #[serde(default)]
            errors: Vec<GraphqlError>,
        }
        let envelope: Envelope = serde_json::from_slice(&body)
            .map_err(|e| self.protocol(format!("{operation}: {e}")))?;
        if let Some(rl) = envelope.data.get("rateLimit")
            && let Some(quota) = graphql_quota(rl)
        {
            self.record_quota(
                Bucket::Graphql,
                quota,
                rl.get("cost").and_then(Value::as_u64),
            );
        }
        if envelope
            .errors
            .iter()
            .any(|e| e.kind.as_deref() == Some("RATE_LIMITED"))
        {
            let reset = lock(&self.limits)
                .graphql
                .map(|q| q.reset_at)
                .filter(|&r| r > self.now())
                .unwrap_or_else(|| self.now() + SECONDARY_BASE_MS);
            return Err(self.rate_limited(Bucket::Graphql, RateLimitKind::Primary, reset));
        }
        lock(&self.limits).strikes = 0;
        if envelope.data.is_null() || envelope.data.as_object().is_some_and(|o| o.is_empty()) {
            let first = envelope.errors.first();
            return Err(match first.and_then(|e| e.kind.as_deref()) {
                Some("NOT_FOUND") => GitHostError::NotFound {
                    what: first.map_or_else(|| operation.to_owned(), |e| e.message.clone()),
                },
                Some("FORBIDDEN") => GitHostError::Forbidden {
                    message: first.map(|e| e.message.clone()).unwrap_or_default(),
                },
                _ => match first {
                    Some(e) => GitHostError::Rejected {
                        message: e.message.clone(),
                    },
                    None => self.protocol(format!("{operation}: no data")),
                },
            });
        }
        Ok(GraphqlResponse {
            data: envelope.data,
            errors: envelope.errors,
        })
    }
}

/// GraphQL's `rateLimit { limit remaining resetAt }`.
fn graphql_quota(rl: &Value) -> Option<Quota> {
    Some(Quota {
        limit: rl.get("limit")?.as_u64()?,
        remaining: rl.get("remaining")?.as_u64()?,
        reset_at: crate::time::parse_rfc3339(rl.get("resetAt")?.as_str()?)?,
    })
}
