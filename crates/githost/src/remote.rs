// SPDX-License-Identifier: Apache-2.0

//! Git remote URLs, normalised, to match a change request to local code.
//!
//! The inbox lists change requests from the signed-in accounts, whether or
//! not their repositories are cloned (ADR 0039). Finding the local clone
//! of one (an open project, a known clone) is a separate, optional step:
//! normalise each local remote with [`RemoteKey::parse`] and compare it
//! with the change request's [`RepoRef::remote_key`](crate::RepoRef::remote_key).
//! Remotes are never used to discover providers or hosts.
//!
//! Every spelling of a remote gives the same key:
//!
//! - `https://github.com/acme/app.git`, `http://…`, with userinfo or a
//!   port, a trailing slash, with or without `.git`;
//! - `ssh://git@github.com:22/acme/app.git`, `git+ssh://…`, `git://…`;
//! - scp-like `git@github.com:acme/app.git`;
//! - GitHub's and GitLab's SSH-over-443 hosts (`ssh.github.com`,
//!   `altssh.gitlab.com`) as the main host.
//!
//! Hosts and paths compare without case (GitHub and GitLab ignore it).
//! Local paths and `file://` URLs have no key.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A remote's identity: host plus repository path, lowercase, without
/// scheme, user, port or `.git`. `github.com/acme/app`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RemoteKey {
    /// The host, e.g. `github.com`.
    pub host: String,
    /// The repository path, e.g. `acme/app` (`group/sub/app` on GitLab).
    pub path: String,
}

impl RemoteKey {
    /// The key of `path` on `host`, normalised.
    pub fn new(host: &str, path: &str) -> Self {
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        let host = match host.as_str() {
            "ssh.github.com" => "github.com".to_owned(),
            "altssh.gitlab.com" => "gitlab.com".to_owned(),
            _ => host,
        };
        let path = path.trim().trim_matches('/');
        let path = path
            .strip_suffix(".git")
            .unwrap_or(path)
            .trim_end_matches('/');
        let path = path
            .split('/')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("/")
            .to_lowercase();
        Self { host, path }
    }

    /// Normalise a git remote URL, or `None` when it is not a remote on a
    /// host (a local path, `file://`, or no `owner/name`).
    pub fn parse(url: &str) -> Option<Self> {
        let url = url.trim();
        if url.is_empty() {
            return None;
        }
        let (authority, path) = if let Some((scheme, rest)) = url.split_once("://") {
            let scheme = scheme.to_ascii_lowercase();
            if !matches!(
                scheme.as_str(),
                "https" | "http" | "ssh" | "git" | "git+ssh" | "ssh+git"
            ) {
                return None;
            }
            match rest.split_once('/') {
                Some((authority, path)) => (authority, path),
                None => return None,
            }
        } else {
            // scp-like `[user@]host:path`. A `/` before the `:` makes it a
            // local path; so does a Windows drive (`C:\…`).
            let (authority, path) = url.split_once(':')?;
            if authority.contains('/') || authority.contains('\\') || authority.len() < 2 {
                return None;
            }
            (authority, path)
        };
        // Drop userinfo and port.
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = if let Some(rest) = host.strip_prefix('[') {
            // An IPv6 literal: `[::1]:22`.
            rest.split_once(']').map(|(h, _)| h)?
        } else {
            host.split_once(':').map_or(host, |(h, _)| h)
        };
        if host.is_empty() {
            return None;
        }
        // Query strings and fragments are not part of a repository path.
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let key = Self::new(host, path);
        (key.path.split('/').count() >= 2).then_some(key)
    }
}

impl fmt::Display for RemoteKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.host, self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProviderKind, RepoRef};

    fn key(url: &str) -> Option<String> {
        RemoteKey::parse(url).map(|k| k.to_string())
    }

    #[test]
    fn every_spelling_of_a_github_remote_is_one_key() {
        let want = Some("github.com/acme-example/checkout".to_owned());
        for url in [
            "https://github.com/acme-example/checkout.git",
            "https://github.com/acme-example/checkout",
            "https://github.com/acme-example/checkout/",
            "https://github.com/acme-example/checkout.git/",
            "https://GitHub.com/Acme-Example/Checkout.git",
            "http://github.com/acme-example/checkout",
            "https://user:secret@github.com/acme-example/checkout.git",
            "https://github.com:443/acme-example/checkout.git",
            "https://github.com/acme-example/checkout.git?ref=x#frag",
            "git@github.com:acme-example/checkout.git",
            "git@github.com:acme-example/checkout",
            "git@github.com:/acme-example/checkout.git",
            "github.com:acme-example/checkout.git",
            "ssh://git@github.com/acme-example/checkout.git",
            "ssh://git@github.com:22/acme-example/checkout.git",
            "ssh://git@ssh.github.com:443/acme-example/checkout.git",
            "git+ssh://git@github.com/acme-example/checkout.git",
            "ssh+git://git@github.com/acme-example/checkout.git",
            "git://github.com/acme-example/checkout.git",
            "  https://github.com/acme-example/checkout.git\n",
        ] {
            assert_eq!(key(url), want, "{url}");
        }
    }

    #[test]
    fn enterprise_and_nested_namespaces() {
        assert_eq!(
            key("https://ghe.example.com/platform/payments.git").as_deref(),
            Some("ghe.example.com/platform/payments")
        );
        assert_eq!(
            key("git@ghe.example.com:platform/payments.git").as_deref(),
            Some("ghe.example.com/platform/payments")
        );
        assert_eq!(
            key("ssh://git@ghe.example.com:2222/platform/payments.git").as_deref(),
            Some("ghe.example.com/platform/payments")
        );
        // GitLab groups nest.
        assert_eq!(
            key("git@gitlab.com:group/sub/app.git").as_deref(),
            Some("gitlab.com/group/sub/app")
        );
        assert_eq!(
            key("ssh://git@altssh.gitlab.com:443/group/sub/app.git").as_deref(),
            Some("gitlab.com/group/sub/app")
        );
        assert_eq!(
            key("ssh://git@[::1]:22/acme/app.git").as_deref(),
            Some("::1/acme/app")
        );
    }

    #[test]
    fn local_paths_and_junk_have_no_key() {
        for url in [
            "",
            "/home/me/src/app",
            "./app",
            "../app.git",
            "file:///home/me/app.git",
            "C:\\src\\app",
            "C:/src/app",
            "https://github.com/acme-example",
            "https://github.com/",
            "https://github.com",
            "git@github.com:app.git",
            "ftp://example.com/acme/app",
            "@:acme/app",
        ] {
            assert_eq!(key(url), None, "{url}");
        }
    }

    #[test]
    fn a_repo_ref_matches_its_remotes() {
        let repo = RepoRef::new(
            ProviderKind::Github,
            "ghe.example.com",
            "Platform",
            "Payments",
        );
        assert_eq!(
            RemoteKey::parse("git@ghe.example.com:platform/payments.git"),
            Some(repo.remote_key())
        );
        assert_ne!(
            RemoteKey::parse("git@github.com:platform/payments.git"),
            Some(repo.remote_key())
        );
        assert_eq!(
            RepoRef::github("acme-example", "checkout")
                .remote_key()
                .to_string(),
            "github.com/acme-example/checkout"
        );
    }
}
