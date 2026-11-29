// SPDX-License-Identifier: Apache-2.0

//! The signed-in accounts' hosts: one [`GitHost`] per `(provider, host)`.
//!
//! The inbox's scope is the accounts, not the open projects (ADR 0039):
//! every change request the user is involved in on every signed-in host
//! shows, cloned or not. Auth (#102) knows the accounts
//! ([`TokenSource::hosts`]); [`HostRegistry::sync`] opens a [`GitHost`] for
//! each signed-in one and drops the rest. There is no detection from git
//! remotes: those only match change requests to local clones
//! ([`crate::remote`]).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::github::{GitHub, GitHubConfig};
use crate::{GitHost, GitHostError, HostInfo, ProviderKind, RepoRef, Result, TokenSource};

/// Open the [`GitHost`] for the account on `info`'s host. `user_agent`
/// names Coqo and its version (`coqo/0.1.1`). Only GitHub (github.com and
/// Enterprise Server) is implemented; any other provider is
/// [`GitHostError::Unsupported`].
pub fn open(
    info: &HostInfo,
    tokens: Arc<dyn TokenSource>,
    user_agent: &str,
) -> Result<Arc<dyn GitHost>> {
    match ProviderKind::parse(&info.provider) {
        Some(ProviderKind::Github) => Ok(Arc::new(GitHub::new(
            GitHubConfig::from_host_info(info),
            tokens,
            user_agent,
        )?)),
        _ => Err(GitHostError::Unsupported {
            provider: info.provider.clone(),
            what: "change requests (Coqo supports only GitHub so far)".into(),
        }),
    }
}

type Key = (ProviderKind, String);

/// The open [`GitHost`]s, by `(provider, host)`.
#[derive(Debug, Default)]
pub struct HostRegistry {
    hosts: Mutex<BTreeMap<Key, Arc<dyn GitHost>>>,
}

impl HostRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    fn key(provider: ProviderKind, host: &str) -> Key {
        (provider, host.to_ascii_lowercase())
    }

    /// Open a host for every signed-in account `tokens` knows, keep the
    /// ones already open, and drop the ones signed out or removed. Returns
    /// the hosts that could not be opened (an unsupported provider, say),
    /// so the UI can say so; the rest still work.
    pub async fn sync(
        &self,
        tokens: Arc<dyn TokenSource>,
        user_agent: &str,
    ) -> Result<Vec<(HostInfo, GitHostError)>> {
        let infos = tokens.hosts().await.map_err(|e| GitHostError::Auth {
            host: String::new(),
            message: e.to_string(),
        })?;
        let mut failed = Vec::new();
        let mut keep = BTreeMap::new();
        for info in infos.into_iter().filter(|i| i.origin.is_some()) {
            let Some(kind) = ProviderKind::parse(&info.provider) else {
                failed.push((
                    info.clone(),
                    GitHostError::Unsupported {
                        provider: info.provider.clone(),
                        what: "unknown provider".into(),
                    },
                ));
                continue;
            };
            let key = Self::key(kind, &info.host);
            if let Some(open) = self.lock().get(&key).cloned() {
                keep.insert(key, open);
                continue;
            }
            match open(&info, tokens.clone(), user_agent) {
                Ok(host) => {
                    keep.insert(key, host);
                }
                Err(e) => failed.push((info, e)),
            }
        }
        *self.lock() = keep;
        Ok(failed)
    }

    /// Add (or replace) a host under its `(provider, host)`.
    pub fn insert(&self, host: Arc<dyn GitHost>) {
        let p = host.provider();
        let key = Self::key(p.kind, &p.host);
        self.lock().insert(key, host);
    }

    /// Remove an account's host (it signed out).
    pub fn remove(&self, provider: ProviderKind, host: &str) -> Option<Arc<dyn GitHost>> {
        self.lock().remove(&Self::key(provider, host))
    }

    /// The host for `(provider, host)`.
    pub fn get(&self, provider: ProviderKind, host: &str) -> Option<Arc<dyn GitHost>> {
        self.lock().get(&Self::key(provider, host)).cloned()
    }

    /// The host `repo` lives on.
    pub fn for_repo(&self, repo: &RepoRef) -> Option<Arc<dyn GitHost>> {
        self.get(repo.provider, &repo.host)
    }

    /// Every host, ordered by provider and host: what the inbox polls.
    pub fn all(&self) -> Vec<Arc<dyn GitHost>> {
        self.lock().values().cloned().collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Key, Arc<dyn GitHost>>> {
        self.hosts.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{GITHUB, StaticTokens};

    fn tokens() -> Arc<dyn TokenSource> {
        Arc::new(
            StaticTokens::new()
                .with(GITHUB, "github.com", "https://api.github.com", "t")
                .with(
                    GITHUB,
                    "ghe.example.com",
                    "https://ghe.example.com/api/v3",
                    "t",
                )
                .signed_out(GITHUB, "old.example.com", "https://old.example.com/api/v3")
                .with("gitlab", "gitlab.com", "https://gitlab.com/api/v4", "t"),
        )
    }

    #[tokio::test]
    async fn sync_opens_every_signed_in_account() {
        let reg = HostRegistry::new();
        let failed = reg.sync(tokens(), "coqo/test").await.unwrap();
        let hosts: Vec<String> = reg
            .all()
            .iter()
            .map(|h| h.provider().host.clone())
            .collect();
        assert_eq!(hosts, ["ghe.example.com", "github.com"]);
        // GitLab is known but not implemented: reported, not fatal.
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0.provider, "gitlab");
        assert!(matches!(failed[0].1, GitHostError::Unsupported { .. }));

        let ghe = reg.get(ProviderKind::Github, "GHE.example.com").unwrap();
        let repo = RepoRef::new(ProviderKind::Github, "ghe.example.com", "a", "b");
        assert_eq!(
            reg.for_repo(&repo).unwrap().provider().host,
            "ghe.example.com"
        );
        assert_eq!(ghe.provider().web_url, "https://ghe.example.com");

        // A second sync keeps the open hosts.
        reg.sync(tokens(), "coqo/test").await.unwrap();
        assert!(Arc::ptr_eq(
            &ghe,
            &reg.get(ProviderKind::Github, "ghe.example.com").unwrap()
        ));

        // Signing out drops the host.
        let fewer: Arc<dyn TokenSource> =
            Arc::new(StaticTokens::new().with(GITHUB, "github.com", "https://api.github.com", "t"));
        reg.sync(fewer, "coqo/test").await.unwrap();
        assert_eq!(reg.all().len(), 1);
        assert!(reg.remove(ProviderKind::Github, "github.com").is_some());
        assert!(reg.all().is_empty());
    }

    #[test]
    fn endpoints_from_host_info() {
        let info = HostInfo {
            provider: GITHUB.into(),
            host: "ghe.example.com".into(),
            web_url: "https://ghe.example.com".into(),
            api_url: "https://ghe.example.com/api/v3".into(),
            origin: None,
            user: None,
        };
        let c = GitHubConfig::from_host_info(&info);
        assert_eq!(c.graphql_url, "https://ghe.example.com/api/graphql");
        assert_eq!(c.rest_url, "https://ghe.example.com/api/v3");
        let dotcom = HostInfo {
            host: "github.com".into(),
            web_url: "https://github.com".into(),
            api_url: "https://api.github.com/".into(),
            ..info
        };
        let c = GitHubConfig::from_host_info(&dotcom);
        assert_eq!(c.graphql_url, "https://api.github.com/graphql");
        assert_eq!(c.rest_url, "https://api.github.com");
        assert_eq!(GitHubConfig::for_host("github.com"), c);
        assert_eq!(
            GitHubConfig::for_host("ghe.example.com").graphql_url,
            "https://ghe.example.com/api/graphql"
        );
    }
}
