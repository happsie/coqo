// SPDX-License-Identifier: Apache-2.0

//! Repository search (`GET /search/repositories`): how Coqo lists the
//! repositories that carry a topic, such as the mods browser's
//! `coqo-mods` (ADR 0055, "Browsing mods on GitHub").
//!
//! github.com only, and usable without a token (a smaller limit). The
//! search API has its own rate limit, so a search never uses up the
//! inbox's.

use serde::Deserialize;

use super::{GitHub, segment};
use crate::{GitHostError, Result};

/// Results per page.
pub const SEARCH_PAGE_SIZE: u32 = 30;
/// The longest text of a query that is kept (characters).
pub const SEARCH_TEXT_LIMIT: usize = 100;

/// One repository of a search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoHit {
    /// `owner/name`.
    pub full_name: String,
    /// Its description, when it has one.
    pub description: Option<String>,
    /// Its stars.
    pub stars: u64,
    /// When it was last pushed to (RFC 3339).
    pub pushed_at: Option<String>,
    /// Its page on the web.
    pub html_url: String,
    /// Its default branch.
    pub default_branch: String,
    /// Whether it is archived.
    pub archived: bool,
}

/// One page of a search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoSearchPage {
    /// The repositories, most stars first.
    pub items: Vec<RepoHit>,
    /// How many repositories match (GitHub lists at most the first 1,000).
    pub total: u64,
    /// Whether the account's token was sent (else the search was anonymous).
    pub authenticated: bool,
}

#[derive(Deserialize)]
struct RawPage {
    #[serde(default)]
    total_count: u64,
    #[serde(default)]
    items: Vec<RawRepo>,
}

#[derive(Deserialize)]
struct RawRepo {
    full_name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    stargazers_count: u64,
    #[serde(default)]
    pushed_at: Option<String>,
    html_url: String,
    #[serde(default)]
    default_branch: String,
    #[serde(default)]
    archived: bool,
}

/// `topic:<topic>` plus `text` (cut at [`SEARCH_TEXT_LIMIT`] characters,
/// trimmed), percent-encoded for a query string. Nothing else goes in.
fn query(topic: &str, text: &str) -> String {
    let text: String = text.trim().chars().take(SEARCH_TEXT_LIMIT).collect();
    let q = if text.trim().is_empty() {
        format!("topic:{topic}")
    } else {
        format!("topic:{topic} {}", text.trim())
    };
    // `segment` encodes everything but unreserved characters; a `:` is
    // fine encoded.
    segment(&q)
}

impl GitHub {
    /// The repositories with the GitHub topic `topic` whose text matches
    /// `text` (qualifiers the user typed are allowed), most stars first,
    /// 30 a page; `page` starts at 1.
    ///
    /// Sends the account's token when there is one and nothing otherwise.
    /// A rate limit is [`GitHostError::RateLimited`] with the reset time.
    pub async fn search_repositories(
        &self,
        topic: &str,
        text: &str,
        page: u32,
    ) -> Result<RepoSearchPage> {
        let url = self.rest(&format!(
            "/search/repositories?q={}&sort=stars&order=desc&per_page={SEARCH_PAGE_SIZE}&page={}",
            query(topic, text),
            page.max(1)
        ));
        let (body, authenticated) = self.http.search_get(&url, "the repository search").await?;
        let raw: RawPage = serde_json::from_slice(&body).map_err(|e| GitHostError::Protocol {
            host: self.config.host.clone(),
            message: format!("repository search: {e}"),
        })?;
        Ok(RepoSearchPage {
            items: raw
                .items
                .into_iter()
                .map(|r| RepoHit {
                    full_name: r.full_name,
                    description: r.description.filter(|d| !d.trim().is_empty()),
                    stars: r.stargazers_count,
                    pushed_at: r.pushed_at,
                    html_url: r.html_url,
                    default_branch: r.default_branch,
                    archived: r.archived,
                })
                .collect(),
            total: raw.total_count,
            authenticated,
        })
    }
}
